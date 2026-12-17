//! One-click update of PolyStrata and Basalt against a local fake GitHub and a stand-in engine (`examples/fake_engine.rs`, built by
//! `cargo test`): sources and trust, the start-up test, rollback, going back to a build that is already there, and every way an
//! update has to leave the old build alone. (Strata's source is covered by unit tests in `update/other.rs`; the real update of
//! all three engines is proved by hand against github.com.) Nothing leaves the machine.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use plinth_engines::adapter::NoProgress;
use plinth_engines::engine_build;
use plinth_engines::update::github::GithubClient;
use plinth_engines::update::other::{read_record, CompatStatus};
use plinth_engines::update::{ChecksumTrust, UpdateOptions, UpdateOutcome, UpdateSupport, Updater};
use plinth_engines::*;
use sha2::{Digest, Sha256};

// ---- the fake server ---------------------------------------------------------------------------

#[derive(Default)]
struct St {
    /// repo -> (tag, files)
    releases: HashMap<String, (String, Vec<(String, Vec<u8>)>)>,
    omit_digest: bool,
    corrupt: bool,
    dl_hits: usize,
}

struct Fake {
    base: String,
    st: Arc<Mutex<St>>,
}

fn sha(b: &[u8]) -> String {
    hex::encode(Sha256::digest(b))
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

fn zip_of(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut buf = Vec::new();
    {
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
        let o = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for (n, b) in files {
            w.start_file(*n, o).unwrap();
            w.write_all(b).unwrap();
        }
        w.finish().unwrap();
    }
    buf
}

fn engine_exe() -> Vec<u8> {
    std::fs::read(example("fake_engine.exe")).unwrap()
}

fn poly_zip(label: &str, src: &str) -> (String, Vec<u8>) {
    let build = format!(r#"{{"version": "0.1.66", "cuda": "13.0", "src": "{src}"}}"#);
    (
        format!("strata-poly-windows-x64-{src}.zip"),
        zip_of(&[("strata-poly.exe", engine_exe()), ("strata-vision.exe", engine_exe()), ("BUILD.json", build.into_bytes()), ("version.txt", label.as_bytes().to_vec())]),
    )
}

fn basalt_zip(tag: &str, format_version: u32) -> (String, Vec<u8>) {
    let top = format!("basalt-{tag}-windows-x64");
    let f = |n: &str| format!("{top}/{n}");
    (
        format!("{top}.zip"),
        zip_of(&[
            (&f("bin/basalt.exe"), engine_exe()),
            (&f("bin/version.txt"), tag.as_bytes().to_vec()),
            (&f("serve/__init__.py"), b"".to_vec()),
            (&f("tools/model_file.py"), format!("MAGIC = b\"BASALTMF\"\nVERSION = {format_version}\n").into_bytes()),
            (&f("requirements.txt"), b"pypdf==7.0.1\n".to_vec()),
        ]),
    )
}

/// A v0.8-style release: the server verifies `uv.lock` at the build root, so the package carries it and pyproject.toml.
fn basalt_lock_zip(tag: &str, format_version: u32, lock: &str) -> (String, Vec<u8>) {
    let top = format!("basalt-{tag}-windows-x64");
    let f = |n: &str| format!("{top}/{n}");
    (
        format!("{top}.zip"),
        zip_of(&[
            (&f("bin/basalt.exe"), engine_exe()),
            (&f("bin/version.txt"), tag.as_bytes().to_vec()),
            (&f("serve/__init__.py"), b"".to_vec()),
            (&f("tools/model_file.py"), format!("MAGIC = b\"BASALTMF\"\nVERSION = {format_version}\n").into_bytes()),
            (&f("pyproject.toml"), b"[project]\nname = \"basalt\"\n".to_vec()),
            (&f("uv.lock"), lock.as_bytes().to_vec()),
        ]),
    )
}

/// The converter source of a stand-in release whose `convert.py --help` is valid for a real Python.
fn converter_zip_for_python(tag: &str) -> (String, Vec<u8>) {
    let top = format!("basalt-{tag}");
    let mut files: Vec<(String, Vec<u8>)> = plinth_engines::basalt::CONVERTER_FILES
        .iter()
        .map(|f| {
            let body = if *f == "convert.py" { "print('--gguf --out --no-vision --compat-bf16 --mmproj --verify')\n".to_string() } else { format!("# {tag} {f}\n") };
            (format!("{top}/tools/convert/{f}"), body.into_bytes())
        })
        .collect();
    files.push((format!("{top}/data/draft-vocab/qwen4-mtp.txt"), b"0\n1\n".to_vec()));
    let refs: Vec<(&str, Vec<u8>)> = files.iter().map(|(n, b)| (n.as_str(), b.clone())).collect();
    (format!("basalt-{tag}-source.zip"), zip_of(&refs))
}

fn test_python() -> Option<PathBuf> {
    let candidates = std::env::var("PLINTH_TEST_PYTHON").ok().into_iter().chain(["python".to_string(), "python3".to_string(), "py".to_string()]);
    plinth_runtime::dialogs::no_system_error_dialogs();
    candidates
        .into_iter()
        .find(|c| std::process::Command::new(c).arg("--version").output().is_ok_and(|o| o.status.success()))
        .map(PathBuf::from)
}

const CONV_REPO: &str = "stand-in/basalt-converter";

/// The converter source of a stand-in Basalt release: `tools/convert` with every file the pack identity is made from, and the
/// draft vocabulary. `marker` is in every file, so the converter of one release is told from another's.
fn converter_zip(tag: &str, marker: &str, leave_out: Option<&str>) -> (String, Vec<u8>) {
    let top = format!("basalt-{tag}");
    let mut files: Vec<(String, Vec<u8>)> = plinth_engines::basalt::CONVERTER_FILES
        .iter()
        .filter(|f| Some(**f) != leave_out)
        .map(|f| (format!("{top}/tools/convert/{f}"), format!("# {marker} {f}\n").into_bytes()))
        .collect();
    files.push((format!("{top}/data/draft-vocab/qwen4-mtp.txt"), b"0\n1\n".to_vec()));
    let refs: Vec<(&str, Vec<u8>)> = files.iter().map(|(n, b)| (n.as_str(), b.clone())).collect();
    (format!("basalt-{tag}-source.zip"), zip_of(&refs))
}

fn leak(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

fn release_json(base: &str, st: &St, repo: &str, tag_asked: Option<&str>) -> Option<String> {
    let (tag, files) = st.releases.get(repo)?;
    if tag_asked.is_some_and(|t| t != tag) {
        return None;
    }
    let assets: Vec<_> = files
        .iter()
        .map(|(n, b)| serde_json::json!({ "name": n, "size": b.len(), "digest": if st.omit_digest { serde_json::Value::Null } else { format!("sha256:{}", sha(b)).into() }, "browser_download_url": format!("{base}/dl/{repo}/{n}") }))
        .collect();
    Some(serde_json::json!({ "tag_name": tag, "name": tag, "html_url": format!("https://github.com/{repo}/releases/tag/{tag}"), "published_at": "2026-12-05T00:00:00Z", "prerelease": false, "body": "notes", "assets": assets }).to_string())
}

fn start_fake() -> Fake {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let st = Arc::new(Mutex::new(St::default()));
    let (st2, base2) = (st.clone(), base.clone());
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { return };
            let (st, base) = (st2.clone(), base2.clone());
            std::thread::spawn(move || {
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut first = String::new();
                r.read_line(&mut first).unwrap();
                let mut range = None;
                loop {
                    let mut h = String::new();
                    if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                        break;
                    }
                    if let Some(v) = h.to_ascii_lowercase().strip_prefix("range:") {
                        range = v.trim().strip_prefix("bytes=").and_then(|v| v.split_once('-'))
                            .and_then(|(a,b)| Some((a.parse::<usize>().ok()?, b.parse::<usize>().ok())));
                    }
                }
                let path = first.split_whitespace().nth(1).unwrap_or("/").to_string();
                let mut st = st.lock().unwrap();
                let (code, body): (&str, Vec<u8>) = if let Some(rest) = path.strip_prefix("/dl/") {
                    if first.starts_with("GET") {
                        st.dl_hits += 1;
                    }
                    let (repo, name) = rest.rsplit_once('/').map(|(a, b)| (a.to_string(), b.to_string())).unwrap_or_default();
                    match st.releases.get(&repo).and_then(|(_, f)| f.iter().find(|(n, _)| *n == name)) {
                        Some((_, b)) => {
                            let mut b = b.clone();
                            if st.corrupt {
                                let m = b.len() / 2;
                                b[m] ^= 0xFF;
                            }
                            ("200 OK", b)
                        }
                        None => ("404 Not Found", vec![]),
                    }
                } else if let Some(rest) = path.strip_prefix("/repos/") {
                    let (repo, tail) = rest.split_once("/releases/").unwrap_or((rest, ""));
                    let tag = tail.strip_prefix("tags/");
                    match release_json(&base, &st, repo, tag) {
                        Some(j) => ("200 OK", j.into_bytes()),
                        None => ("404 Not Found", br#"{"message":"Not Found"}"#.to_vec()),
                    }
                } else {
                    ("404 Not Found", vec![])
                };
                if let Some((start,end)) = range.filter(|_| code == "200 OK" && !body.is_empty()) {
                    let end = end.unwrap_or(body.len()-1).min(body.len()-1);
                    if start <= end {
                        let _ = write!(s, "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len(), end+1-start);
                        let _ = s.write_all(&body[start..=end]);
                        return;
                    }
                }
                let _ = write!(s, "HTTP/1.1 {code}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = s.write_all(&body);
            });
        }
    });
    Fake { base, st }
}

impl Fake {
    fn publish(&self, repo: &str, tag: &str, files: Vec<(String, Vec<u8>)>) {
        self.st.lock().unwrap().releases.insert(repo.into(), (tag.into(), files));
    }
    fn dl_hits(&self) -> usize {
        self.st.lock().unwrap().dl_hits
    }
    fn updater(&self, lib: &Library) -> Updater {
        let gh = GithubClient::new(lib, &[], None).unwrap().with_bases(&self.base, &self.base).with_token(None);
        Updater::new(lib.clone(), &[], None).unwrap().with_github(gh)
    }
    /// The updater with the converter pin of the stand-in Basalt release `tag`: the pinned converter source is `zip` (served by
    /// this fake), or is not served at all when `zip` is `None`.
    fn updater_with_converter_zip(&self, lib: &Library, tag: &str, zip: Option<(String, Vec<u8>)>) -> Updater {
        let (name, bytes) = zip.clone().unwrap_or_else(|| converter_zip(tag, tag, None));
        let asset = plinth_engines::assets::Asset { name: leak(name.clone()), url: leak(format!("{}/dl/{CONV_REPO}/{name}", self.base)), size: bytes.len() as u64, sha256: leak(sha(&bytes)) };
        if zip.is_some() {
            self.publish(CONV_REPO, "src", vec![(name, bytes)]);
        }
        self.updater(lib).with_basalt_converter_pin(tag, asset)
    }
    /// The updater for a stand-in Basalt release `tag` whose converter is complete and served.
    fn updater_with_converter(&self, lib: &Library, tag: &str) -> Updater {
        self.updater_with_converter_zip(lib, tag, Some(converter_zip(tag, tag, None)))
    }
}

// ---- builds that are already installed -----------------------------------------------------------

fn write_engine_json(dir: &Path, engine: &str, version: &str, server_exe: &str, bin_dir: &str, components: serde_json::Value) {
    write_engine_json_mode(dir, engine, version, "downloaded", server_exe, bin_dir, components)
}

fn write_engine_json_mode(dir: &Path, engine: &str, version: &str, mode: &str, server_exe: &str, bin_dir: &str, components: serde_json::Value) {
    write_engine_json_at(dir, engine, version, mode, server_exe, bin_dir, components, "2026-01-01T00:00:00.000Z", None)
}

fn write_engine_json_at(dir: &Path, engine: &str, version: &str, mode: &str, server_exe: &str, bin_dir: &str, components: serde_json::Value, created_at: &str, manifest: Option<bool>) {
    let mut j = serde_json::json!({ "engine": engine, "version": version, "backend": "cuda13", "commit": null, "mode": mode, "server_exe": server_exe, "bin_dir": bin_dir,
        "components": components, "imported_from": null, "created_at": created_at });
    // `None` is a record from before the field existed; a trusted install or update writes `true`, a hand import `false`
    if let Some(m) = manifest {
        j["manifest"] = serde_json::json!(m);
    }
    std::fs::write(dir.join("engine.json"), j.to_string()).unwrap();
}

/// The PolyStrata control folder a real 0.1.9 install writes: the source under the old folder name, the pinned assets in
/// its own `component.json`, and the `terminal` tree 0.1.9 records as the build's `control_dir`. Returns the component
/// folder and the terminal tree.
fn poly_control_019(lib: &Library, folder: &str) -> (PathBuf, PathBuf) {
    let root = lib.root().join("components").join(folder);
    let terminal = root.join("PolyStrata-461eeedf").join("terminal");
    std::fs::create_dir_all(terminal.join("serve")).unwrap();
    std::fs::create_dir_all(terminal.join("tools")).unwrap();
    std::fs::write(terminal.join("serve").join("server.py"), "# serves strata-poly\n").unwrap();
    std::fs::write(terminal.join("tools").join("strata_tokenizer.py"), "# tokenizer\n").unwrap();
    poly_receipt(&root, &[plinth_engines::assets::POLY_CONTROL]);
    (root, terminal)
}

/// The `component.json` an install writes: the pinned assets, exactly as the installer records them.
fn poly_receipt(root: &Path, assets: &[plinth_engines::assets::Asset]) {
    let receipt = serde_json::json!({
        "component": "polystrata-control-df2c3ff3",
        "assets": assets.iter().map(|a| serde_json::json!({"name": a.name, "size": a.size, "sha256": a.sha256})).collect::<Vec<_>>(),
        "installed_at": "2026-01-01T00:00:00Z",
    });
    std::fs::write(root.join("component.json"), serde_json::to_vec_pretty(&receipt).unwrap()).unwrap();
}

/// The real 0.1.9 record: Python from the Strata bundle and the control `terminal` tree inside the old component folder.
fn install_old_poly(lib: &Library) {
    let d = lib.build_dir(EngineId::Polystrata, "0.1.66-cuda13");
    std::fs::create_dir_all(&d).unwrap();
    for n in ["strata-poly.exe", "strata-vision.exe"] {
        std::fs::write(d.join(n), engine_exe()).unwrap();
    }
    std::fs::write(d.join("version.txt"), "poly.10").unwrap();
    for n in ["cudart64_13.dll", "cublas64_13.dll", "cublasLt64_13.dll"] {
        std::fs::write(d.join(n), format!("old {n}")).unwrap();
    }
    let (_, terminal) = poly_control_019(lib, "polystrata-control-df2c3ff3");
    let python = lib.root().join("components").join("strata-control-0.1.77").join("python").join("python.exe");
    std::fs::create_dir_all(python.parent().unwrap()).unwrap();
    std::fs::write(&python, engine_exe()).unwrap();
    let rel = |p: &Path| p.strip_prefix(lib.root()).unwrap().to_string_lossy().replace('\\', "/");
    write_engine_json(&d, "polystrata", "0.1.66", "strata-poly.exe", "", serde_json::json!({
        "control_dir": format!("lib:{}", rel(&terminal)),
        "python": format!("lib:{}", rel(&python)),
    }));
}

/// The same build with its `control_dir` pointing somewhere else (a pinned folder under the new name, or an imported
/// folder outside `components/`), for the cases that are not the shipped 0.1.9 layout.
fn install_old_poly_with_control_dir(lib: &Library, control_dir: &Path) {
    install_old_poly(lib);
    let d = lib.build_dir(EngineId::Polystrata, "0.1.66-cuda13");
    let rel = |p: &Path| p.strip_prefix(lib.root()).map(|r| format!("lib:{}", r.to_string_lossy().replace('\\', "/"))).unwrap_or_else(|_| p.to_string_lossy().replace('\\', "/"));
    let python = lib.root().join("components").join("strata-control-0.1.77").join("python").join("python.exe");
    write_engine_json(&d, "polystrata", "0.1.66", "strata-poly.exe", "", serde_json::json!({
        "control_dir": rel(control_dir),
        "python": rel(&python),
    }));
}

fn install_old_basalt(lib: &Library) {
    let d = lib.build_dir(EngineId::Basalt, "v0.6.2-cuda13");
    std::fs::create_dir_all(d.join("src").join("bin")).unwrap();
    std::fs::create_dir_all(d.join("src").join("tools")).unwrap();
    std::fs::create_dir_all(d.join("runtime")).unwrap();
    std::fs::create_dir_all(d.join("converter")).unwrap();
    std::fs::write(d.join("src").join("bin").join("basalt.exe"), engine_exe()).unwrap();
    std::fs::write(d.join("src").join("bin").join("version.txt"), "v0.6.2").unwrap();
    std::fs::write(d.join("src").join("tools").join("model_file.py"), "VERSION = 2\n").unwrap();
    std::fs::write(d.join("runtime").join("cudart64_13.dll"), "cuda").unwrap();
    std::fs::write(d.join("converter").join("convert.py"), "# converter").unwrap();
    write_engine_json(&d, "basalt", "v0.6.2", "src/bin/basalt.exe", "src/bin", serde_json::json!({ "runtime_dir": "root:runtime", "converter_dir": "root:converter", "python": example("fake_engine.exe").to_string_lossy() }));
}

/// A model that is exactly the verified file set, by size (the files hold nothing; nothing reads them here).
///
/// `None` when this machine has no room for stand-ins of the pinned sizes: the two parts are 36.2 GB together, so a volume
/// with less scratch than that fails the `set_len` instead of skipping. The caller says so and passes, as `basalt`'s own
/// `pinned_model` does.
fn pinned_model(lib: &Library, dir: &Path) -> Option<ModelFiles> {
    let mut shards: Vec<PathBuf> = Vec::new();
    for (i, p) in plinth_engines::qwen4::GGUF_SHARDS.iter().enumerate() {
        let f = dir.join(format!("pinned-{i}.gguf"));
        let file = std::fs::File::create(&f).unwrap();
        if let Err(e) = file.set_len(p.size) {
            if e.kind() == std::io::ErrorKind::StorageFull {
                eprintln!("no room for a {} byte stand-in ({e}): skipped, this test needs about 37 GB of scratch", p.size);
                return None;
            }
            panic!("{}: {e}", f.display());
        }
        shards.push(f);
    }
    // the published hashes as a download records them for these versions of the files, so the content counts as shown
    for (f, p) in shards.iter().zip(plinth_engines::qwen4::GGUF_SHARDS.iter()) {
        plinth_engines::model_digest::record(lib, f, p.sha256, plinth_engines::model_digest::Origin::Download).unwrap();
    }
    Some(ModelFiles { name: "m".into(), shards, total_bytes: 0, facts: Default::default(), companions: vec![] })
}

fn setup() -> (tempfile::TempDir, Library, Fake) {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    install_old_poly(&lib);
    install_old_basalt(&lib);
    (t, lib, start_fake())
}

fn active(lib: &Library, engine: EngineId) -> String {
    engine_build::installed_builds(lib, engine)[0].build.version.clone()
}

fn dirs(lib: &Library, engine: EngineId) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(lib.engines_dir(engine)).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n != "active.json").collect();
    v.sort();
    v
}

const POLY: &str = "simplexai-labs/PolyStrata";
const BASALT: &str = "jesdga95/basalt";

fn publish_poly(fake: &Fake, tag: &str, src: &str) {
    fake.publish(POLY, tag, vec![poly_zip(tag, src)]);
}

// ---- PolyStrata ---------------------------------------------------------------------------------

#[test]
fn polystrata_checks_updates_tests_the_new_build_and_goes_back_and_forth() {
    let (_t, lib, fake) = setup();
    publish_poly(&fake, "v0.2.20-poly.13", "2b4f42c548a8bd87");
    let u = fake.updater(&lib);

    let i = u.check(EngineId::Polystrata, true);
    assert_eq!(i.support, UpdateSupport::Automatic);
    assert!(i.update_available, "{i:?}");
    assert_eq!(i.latest_version.as_deref(), Some("v0.2.20-poly.13"));
    assert_eq!(i.checksum_trust, Some(ChecksumTrust::GithubOfficial));
    assert!(i.sha256_published && i.other_gpus.is_some());
    assert_eq!(fake.dl_hits(), 0, "a check downloads nothing");

    let rep = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}: {:?}", rep.message, rep.failed_step);
    assert_eq!(rep.from.as_deref(), Some("0.1.66"));
    assert_eq!(rep.to.as_deref(), Some("0.1.66+2b4f42c5"));
    assert_eq!(rep.checksum_trust, Some(ChecksumTrust::GithubOfficial));
    assert!(rep.smoke.as_ref().unwrap().passed);
    assert!(rep.message.contains("v0.2.20-poly.13"), "{}", rep.message);
    assert_eq!(active(&lib, EngineId::Polystrata), "0.1.66+2b4f42c5");
    assert_eq!(dirs(&lib, EngineId::Polystrata), ["0.1.66+2b4f42c5-cuda13", "0.1.66-cuda13"]);
    // the CUDA libraries are the old build's, linked; the old build is untouched; the update is on record
    let new = lib.build_dir(EngineId::Polystrata, "0.1.66+2b4f42c5-cuda13");
    assert_eq!(std::fs::read_to_string(new.join("cudart64_13.dll")).unwrap(), "old cudart64_13.dll");
    assert!(lib.build_dir(EngineId::Polystrata, "0.1.66-cuda13").join("strata-poly.exe").is_file());
    assert_eq!(read_record(&new).unwrap().release_tag, "v0.2.20-poly.13");
    // the tokenizer files of PolyStrata are small and made again by themselves
    assert_eq!(rep.derived.as_ref().unwrap().status, CompatStatus::NothingPrepared);

    // nothing newer now
    let again = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(again.outcome, UpdateOutcome::AlreadyLatest);
    assert!(!u.check(EngineId::Polystrata, true).update_available);

    // back, and forward again without a download
    let hits = fake.dl_hits();
    let back = u.rollback(EngineId::Polystrata, false).unwrap();
    assert_eq!((back.from.as_str(), back.to.as_str()), ("0.1.66+2b4f42c5", "0.1.66"));
    assert_eq!(active(&lib, EngineId::Polystrata), "0.1.66");
    assert!(u.check(EngineId::Polystrata, true).update_available);
    let fwd = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(fwd.outcome, UpdateOutcome::SwitchedToExisting, "{}", fwd.message);
    assert_eq!(fake.dl_hits(), hits);
    assert_eq!(active(&lib, EngineId::Polystrata), "0.1.66+2b4f42c5");
}

#[test]
fn a_new_build_that_fails_its_start_up_test_is_not_used_and_leaves_no_folder() {
    let (_t, lib, fake) = setup();
    publish_poly(&fake, "v0.2.20-poly.13", "2b4f42c548a8bd87");
    let u = fake.updater(&lib);
    let rep = u.update(EngineId::Polystrata, &UpdateOptions { test_fail_smoke: true, ..Default::default() }, &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Failed);
    assert_eq!(rep.failed_step.as_deref(), Some("smoke_test"));
    assert!(!rep.smoke.as_ref().unwrap().passed);
    assert_eq!(rep.active_version.as_deref(), Some("0.1.66"));
    assert_eq!(active(&lib, EngineId::Polystrata), "0.1.66");
    assert_eq!(dirs(&lib, EngineId::Polystrata), ["0.1.66-cuda13"], "no half-made build is left (a leftover `.installing` folder would be listed)");
    // with no previous build there is nothing to roll back to
    assert!(u.rollback(EngineId::Polystrata, false).is_err());
}

#[test]
fn a_package_without_a_published_checksum_or_with_damaged_bytes_is_never_installed() {
    let (_t, lib, fake) = setup();
    publish_poly(&fake, "v0.2.20-poly.13", "2b4f42c548a8bd87");
    let u = fake.updater(&lib);
    fake.st.lock().unwrap().omit_digest = true;
    let rep = u.update(EngineId::Polystrata, &UpdateOptions { force_refresh: true, ..Default::default() }, &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Failed, "{}", rep.message);
    assert_eq!(fake.dl_hits(), 0, "nothing is downloaded without a checksum to check it against");
    assert!(rep.message.contains("still active"), "{}", rep.message);
    {
        let mut st = fake.st.lock().unwrap();
        st.omit_digest = false;
        st.corrupt = true;
    }
    let rep = u.update(EngineId::Polystrata, &UpdateOptions { force_refresh: true, ..Default::default() }, &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Failed, "{}", rep.message);
    assert!(matches!(rep.failed_step.as_deref(), Some("download") | Some("verify")), "{:?}", rep.failed_step);
    assert_eq!(active(&lib, EngineId::Polystrata), "0.1.66");
    assert_eq!(dirs(&lib, EngineId::Polystrata), ["0.1.66-cuda13"]);
}

#[test]
fn a_running_engine_is_not_updated_and_a_big_download_is_refused() {
    let (_t, lib, fake) = setup();
    publish_poly(&fake, "v0.2.20-poly.13", "2b4f42c548a8bd87");
    let u = fake.updater(&lib);
    let e = u.update(EngineId::Polystrata, &UpdateOptions { engine_running: true, ..Default::default() }, &NoProgress).unwrap_err();
    assert!(matches!(e, Error::AlreadyRunning { .. }), "{e}");
    let e = u.update(EngineId::Polystrata, &UpdateOptions { max_download_bytes: 1000, ..Default::default() }, &NoProgress).unwrap_err();
    assert!(e.to_string().contains("above the"), "{e}");
    assert_eq!(fake.dl_hits(), 0);
}

// ---- PolyStrata: the control source the update records -------------------------------------------

/// A real 0.1.9 install updates and the new build records the `terminal` tree the old record names, not the component
/// folder beside it. The folder is left exactly as it was: no rename, no copy, no delete.
#[test]
fn a_real_019_install_updates_and_records_the_control_tree_it_has() {
    let (_t, lib, fake) = setup();
    let legacy = lib.root().join("components").join("polystrata-control-df2c3ff3");
    let terminal = legacy.join("PolyStrata-461eeedf").join("terminal");
    publish_poly(&fake, "v0.2.20-poly.13", "2b4f42c548a8bd87");
    let u = fake.updater(&lib);
    let rep = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}: {:?}", rep.message, rep.failed_step);
    let build = engine_build::installed_from(&lib.build_dir(EngineId::Polystrata, "0.1.66+2b4f42c5-cuda13")).expect("the new build");
    let ctl = build.components.get("control_dir").expect("the update records a control folder");
    assert_eq!(ctl, &terminal, "the tree 0.1.9 recorded, the one a start reads");
    assert!(ctl.join("serve").join("server.py").is_file() && ctl.join("tools").join("strata_tokenizer.py").is_file(), "a start can read the server and the tools from it");
    assert!(legacy.join("component.json").is_file(), "the old folder is not moved, deleted or rewritten");
    assert!(!lib.root().join("components").join("polystrata-control-461eeedf").exists(), "and nothing is copied to the new name");
}

/// A library whose PolyStrata control already sits under the pinned component name updates to the tree inside that
/// folder, and the folder is left as it is.
#[test]
fn a_pinned_control_under_its_new_name_is_recorded_as_the_tree_inside_it() {
    let (_t, lib, fake) = setup();
    let (root, terminal) = poly_control_019(&lib, "polystrata-control-461eeedf");
    std::fs::remove_dir_all(lib.root().join("components").join("polystrata-control-df2c3ff3")).unwrap();
    install_old_poly_with_control_dir(&lib, &terminal);
    publish_poly(&fake, "v0.2.20-poly.13", "2b4f42c548a8bd87");
    let u = fake.updater(&lib);
    let rep = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}: {:?}", rep.message, rep.failed_step);
    let build = engine_build::installed_from(&lib.build_dir(EngineId::Polystrata, "0.1.66+2b4f42c5-cuda13")).expect("the new build");
    assert_eq!(build.components.get("control_dir"), Some(&terminal), "the tree inside the pinned folder");
    assert!(terminal.join("serve").join("server.py").is_file());
    assert!(root.join("component.json").is_file(), "the folder is not moved or rewritten");
}

/// The control source is truly gone (the folder was removed after the install): the update stops before a build is
/// written, keeps the old build active, and the same update succeeds once the pinned control is installed.
#[test]
fn a_missing_control_source_stops_the_update_and_the_old_build_stays() {
    let (_t, lib, fake) = setup();
    std::fs::remove_dir_all(lib.root().join("components").join("polystrata-control-df2c3ff3")).unwrap();
    publish_poly(&fake, "v0.2.20-poly.13", "2b4f42c548a8bd87");
    let u = fake.updater(&lib);
    let rep = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Failed, "{}", rep.message);
    assert_eq!(rep.failed_step.as_deref(), Some("unpack"), "{:?}", rep.failed_step);
    assert!(rep.message.contains("--only polystrata-control") && rep.message.contains("left as they are"), "{}", rep.message);
    assert_eq!(active(&lib, EngineId::Polystrata), "0.1.66");
    assert_eq!(dirs(&lib, EngineId::Polystrata), ["0.1.66-cuda13"], "no half-made build is left");
    // the pinned control installed (what `plinth engine install --only polystrata-control` writes), and the same update again
    let (root, terminal) = poly_control_019(&lib, "polystrata-control-461eeedf");
    let rep = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}: {:?}", rep.message, rep.failed_step);
    let build = engine_build::installed_from(&lib.build_dir(EngineId::Polystrata, "0.1.66+2b4f42c5-cuda13")).expect("the new build");
    assert_eq!(build.components.get("control_dir"), Some(&terminal), "the pinned tree, not the missing old one");
    assert!(root.join("component.json").is_file());
}

/// A receipt that cannot be read, names another source, or proves a folder whose `terminal` tree is gone is not trusted:
/// the update refuses and leaves the folder and the old build alone.
#[test]
fn a_damaged_or_mismatched_control_folder_is_not_trusted() {
    for case in ["damaged receipt", "another source", "no terminal tree"] {
        let (_t, lib, fake) = setup();
        let legacy = lib.root().join("components").join("polystrata-control-df2c3ff3");
        match case {
            "damaged receipt" => std::fs::write(legacy.join("component.json"), b"{ not json").unwrap(),
            "another source" => {
                let old = serde_json::json!({
                    "component": "polystrata-control-df2c3ff3",
                    "assets": [{
                        "name": "polystrata-control-df2c3ff3002cd8af4c914c7fe4ee21379a5210d3.zip",
                        "size": 56_898_792u64,
                        "sha256": "7fb0e6456423e7871c3d1b37f581f9f66f1d7898579db35cc043151408ebf750",
                    }],
                    "installed_at": "2026-01-01T00:00:00Z",
                });
                std::fs::write(legacy.join("component.json"), serde_json::to_vec_pretty(&old).unwrap()).unwrap();
            }
            _ => std::fs::remove_dir_all(legacy.join("PolyStrata-461eeedf")).unwrap(),
        }
        publish_poly(&fake, "v0.2.20-poly.13", "2b4f42c548a8bd87");
        let u = fake.updater(&lib);
        let rep = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
        assert_eq!(rep.outcome, UpdateOutcome::Failed, "{case}: {}", rep.message);
        assert_eq!(rep.failed_step.as_deref(), Some("unpack"), "{case}: {:?}", rep.failed_step);
        assert!(rep.message.contains("--only polystrata-control") && rep.message.contains("left as they are"), "{case}: {}", rep.message);
        assert_eq!(active(&lib, EngineId::Polystrata), "0.1.66", "{case}");
        assert_eq!(dirs(&lib, EngineId::Polystrata), ["0.1.66-cuda13"], "{case}: no half-made build");
        assert!(legacy.join("component.json").is_file(), "{case}: the folder is left as it is");
    }
}

/// A control folder the person imported from outside `components/` is theirs: the update records it as it is and demands
/// nothing pinned instead.
#[test]
fn an_imported_control_folder_is_kept_as_the_persons_own() {
    let (_t, lib, fake) = setup();
    let own = lib.root().join("person").join("polystrata-control");
    let terminal = own.join("PolyStrata-461eeedf").join("terminal");
    std::fs::create_dir_all(terminal.join("serve")).unwrap();
    std::fs::create_dir_all(terminal.join("tools")).unwrap();
    std::fs::write(terminal.join("serve").join("server.py"), "# serves strata-poly\n").unwrap();
    std::fs::write(terminal.join("tools").join("strata_tokenizer.py"), "# tokenizer\n").unwrap();
    poly_receipt(&own, &[plinth_engines::assets::POLY_CONTROL]);
    install_old_poly_with_control_dir(&lib, &terminal);
    publish_poly(&fake, "v0.2.20-poly.13", "2b4f42c548a8bd87");
    let u = fake.updater(&lib);
    let rep = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}: {:?}", rep.message, rep.failed_step);
    let build = engine_build::installed_from(&lib.build_dir(EngineId::Polystrata, "0.1.66+2b4f42c5-cuda13")).expect("the new build");
    assert_eq!(build.components.get("control_dir"), Some(&terminal), "the person's own folder, used in place");
    assert!(own.join("component.json").is_file() && terminal.join("serve").join("server.py").is_file());
    assert!(!lib.root().join("components").join("polystrata-control-461eeedf").exists(), "nothing is installed into the library for it");
}

// ---- Basalt ---------------------------------------------------------------------------------------

#[test]
fn basalt_updates_to_a_release_that_reads_the_same_pack_format_and_keeps_its_converter_and_runtime() {
    let (_t, lib, fake) = setup();
    fake.publish(BASALT, "v0.7.2", vec![basalt_zip("v0.7.2", 2)]);
    let u = fake.updater_with_converter(&lib, "v0.7.2");
    let i = u.check(EngineId::Basalt, true);
    assert!(i.update_available && i.support == UpdateSupport::Automatic, "{i:?}");
    assert_eq!(i.derived.as_ref().unwrap().status, CompatStatus::NothingPrepared, "no pack was converted in this library");

    let rep = u.update(EngineId::Basalt, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}", rep.message);
    assert_eq!(active(&lib, EngineId::Basalt), "v0.7.2");
    let b = &engine_build::installed_builds(&lib, EngineId::Basalt)[0];
    assert!(b.server_exe.ends_with("bin/basalt.exe") || b.server_exe.ends_with("bin\\basalt.exe"), "{:?}", b.server_exe);
    // the top folder of the archive is gone; converter and runtime are the old build's files, linked
    assert!(b.root.join("serve").join("__init__.py").is_file());
    // the converter is the new release's own, inside the new build (the old build's is never carried over)
    assert_eq!(b.components["converter_dir"], b.root.join("converter"));
    assert_eq!(std::fs::read_to_string(b.components["converter_dir"].join("convert.py")).unwrap(), "# v0.7.2 convert.py\n");
    assert_eq!(std::fs::read_to_string(b.components["runtime_dir"].join("cudart64_13.dll")).unwrap(), "cuda");
    assert!(b.components["python"].is_file());
    assert_eq!(plinth_engines::basalt::build_format_version(b), Some(2));
    assert_eq!(dirs(&lib, EngineId::Basalt), ["v0.6.2-cuda13", "v0.7.2-cuda13"]);
    // both builds read the format of the pack
    assert_eq!(plinth_engines::basalt::build_format_version(&engine_build::installed_builds(&lib, EngineId::Basalt)[1]), Some(2));
    assert_eq!(u.rollback(EngineId::Basalt, false).unwrap().to, "v0.6.2");
}

/// A converted pack stamped for the old Basalt build, with a header that says format 2 like the new releases do.
fn stamp_pack_made_by_old_basalt(lib: &Library) {
    let old = &engine_build::installed_builds(lib, EngineId::Basalt)[0];
    for f in plinth_engines::basalt::CONVERTER_FILES {
        let p = old.components["converter_dir"].join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, format!("# {f}")).unwrap();
    }
    let ad = plinth_engines::basalt::BasaltAdapter::new(lib.clone());
    let (dir, _) = ad.pack_status(old).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    let pack = dir.join(plinth_engines::basalt::PACK_NAME);
    let mut head = b"BASALTMF".to_vec();
    head.extend_from_slice(&2u32.to_le_bytes());
    head.extend_from_slice(&[0u8; 52]);
    std::fs::write(&pack, head).unwrap();
    plinth_core::fingerprint::write_stamp(&dir, &ad.pack_inputs(old).unwrap(), &[pack]).unwrap();
    assert!(ad.pack_status(old).unwrap().1.usable());
}

#[test]
fn a_converted_pack_made_by_the_old_basalt_needs_conversion_for_the_new_release_although_both_write_format_2() {
    let (_t, lib, fake) = setup();
    stamp_pack_made_by_old_basalt(&lib);
    fake.publish(BASALT, "v0.7.2", vec![basalt_zip("v0.7.2", 2)]);
    let u = fake.updater_with_converter(&lib, "v0.7.2");
    let d = u.check(EngineId::Basalt, true).derived.expect("the pack is looked at");
    assert_eq!(d.status, CompatStatus::NeedsConversionRequant, "{}", d.detail);
    assert_eq!(d.conversion_bytes, Some(47_300_000_000));
    assert!(d.detail.contains("made by Basalt v0.6.2") && d.detail.contains("never does that by itself"), "{}", d.detail);
    // the update goes through, says the same, converts nothing, and the model stays on the build its pack belongs to
    let rep = u.update(EngineId::Basalt, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}", rep.message);
    assert_eq!(rep.derived.as_ref().unwrap().status, CompatStatus::NeedsConversionRequant);
    let ad = plinth_engines::basalt::BasaltAdapter::new(lib.clone());
    let builds = engine_build::installed_builds(&lib, EngineId::Basalt);
    assert_eq!(builds[0].build.version, "v0.7.2");
    assert!(!ad.pack_status(&builds[0]).unwrap().1.usable());
    assert!(ad.pack_status(&builds[1]).unwrap().1.usable(), "the old pack still belongs to the old build");
    let Some(model) = pinned_model(&lib, _t.path()) else { return };
    assert_eq!(ad.pick_build_for(&LaunchOptions::default(), &model).unwrap().0.build.version, "v0.6.2");
}
#[test]
fn a_release_whose_name_and_size_disagree_with_the_pinned_one_is_refused() {
    let (_t, lib, fake) = setup();
    // the name Plinth has pinned (v0.7.1), other bytes
    fake.publish(BASALT, "v0.7.1", vec![basalt_zip("v0.7.1", 2)]);
    let u = fake.updater(&lib);
    let rep = u.update(EngineId::Basalt, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Failed, "{}", rep.message);
    assert!(rep.message.contains("pinned"), "{}", rep.message);
    assert_eq!(fake.dl_hits(), 0);
    assert_eq!(active(&lib, EngineId::Basalt), "v0.6.2");
    assert_eq!(dirs(&lib, EngineId::Basalt), ["v0.6.2-cuda13"]);
}

#[test]
fn a_release_without_the_executable_does_not_install() {
    let (_t, lib, fake) = setup();
    let (name, _) = basalt_zip("v0.7.2", 2);
    fake.publish(BASALT, "v0.7.2", vec![(name, zip_of(&[("basalt-v0.7.2-windows-x64/serve/__init__.py", vec![])]))]);
    let rep = fake.updater_with_converter(&lib, "v0.7.2").update(EngineId::Basalt, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Failed, "{}", rep.message);
    assert_eq!(rep.failed_step.as_deref(), Some("unpack"));
    assert_eq!(dirs(&lib, EngineId::Basalt), ["v0.6.2-cuda13"]);
}

#[test]
fn a_basalt_update_brings_the_converter_of_its_own_release_and_prepare_is_not_refused_for_it() {
    let (_t, lib, fake) = setup();
    fake.publish(BASALT, "v0.7.2", vec![basalt_zip("v0.7.2", 2)]);
    let u = fake.updater_with_converter(&lib, "v0.7.2");
    let rep = u.update(EngineId::Basalt, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}", rep.message);
    let builds = engine_build::installed_builds(&lib, EngineId::Basalt);
    let (new, old) = (&builds[0], &builds[1]);
    assert_eq!((new.build.version.as_str(), old.build.version.as_str()), ("v0.7.2", "v0.6.2"));
    // every file the pack identity is made from is the new release's; the old build keeps its own converter
    for f in plinth_engines::basalt::CONVERTER_FILES {
        assert_eq!(std::fs::read_to_string(new.root.join("converter").join(f)).unwrap(), format!("# v0.7.2 {f}\n"), "{f}");
    }
    assert_eq!(std::fs::read_to_string(old.root.join("converter").join("convert.py")).unwrap(), "# converter");
    // the pack inputs of the new build can be made (a converter that a build refuses would fail here), and they differ from the old build's
    let ad = plinth_engines::basalt::BasaltAdapter::new(lib.clone());
    ad.pack_inputs(new).expect("the new build's converter is accepted");
    // the converter is recorded in the install manifest, which the folder matches
    let m = plinth_engines::build_manifest::verify(&new.root).expect("the new build is as its manifest says");
    assert!(m.upstream.assets.iter().any(|a| a.name == "basalt-v0.7.2-source.zip"), "{:?}", m.upstream.assets);
    // nothing was converted by the update
    assert!(!ad.pack_status(new).unwrap().1.usable());
    assert_eq!(rep.derived.as_ref().unwrap().status, CompatStatus::NothingPrepared);
}

#[test]
fn a_basalt_update_whose_converter_cannot_be_fetched_or_is_incomplete_does_not_switch() {
    // not served at all
    let (_t, lib, fake) = setup();
    fake.publish(BASALT, "v0.7.2", vec![basalt_zip("v0.7.2", 2)]);
    let u = fake.updater_with_converter_zip(&lib, "v0.7.2", None);
    let rep = u.update(EngineId::Basalt, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Failed, "{}", rep.message);
    assert_eq!(active(&lib, EngineId::Basalt), "v0.6.2");
    assert_eq!(dirs(&lib, EngineId::Basalt), ["v0.6.2-cuda13"], "no half-made build is left");
    assert_eq!(std::fs::read_to_string(lib.build_dir(EngineId::Basalt, "v0.6.2-cuda13").join("converter").join("convert.py")).unwrap(), "# converter");

    // served, but a file of the pack identity is missing from it: the old build's file is not used in its place
    let (_t, lib, fake) = setup();
    fake.publish(BASALT, "v0.7.2", vec![basalt_zip("v0.7.2", 2)]);
    let u = fake.updater_with_converter_zip(&lib, "v0.7.2", Some(converter_zip("v0.7.2", "v0.7.2", Some("hc8.py"))));
    let rep = u.update(EngineId::Basalt, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Failed, "{}", rep.message);
    assert_eq!(rep.failed_step.as_deref(), Some("unpack"));
    assert_eq!(active(&lib, EngineId::Basalt), "v0.6.2");
    assert_eq!(dirs(&lib, EngineId::Basalt), ["v0.6.2-cuda13"]);
}

#[test]
fn a_basalt_release_without_a_pinned_converter_is_not_offered() {
    let (_t, lib, fake) = setup();
    fake.publish(BASALT, "v0.7.2", vec![basalt_zip("v0.7.2", 2)]);
    let u = fake.updater(&lib); // no pin for v0.7.2
    let rep = u.update(EngineId::Basalt, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Failed, "{}", rep.message);
    assert!(rep.message.contains("converter"), "{}", rep.message);
    assert_eq!(fake.dl_hits(), 0);
    assert_eq!(active(&lib, EngineId::Basalt), "v0.6.2");
}

/// v0.8.0's `basalt serve` checks its interpreter against the release's `uv.lock`. An update that carries the old
/// Strata-control Python (missing pypdf, Pillow 13 instead of 12.3.0) must fail before switching, keep the old build
/// active and leave no staging folder; after the user repairs that Python with the nine locked packages, the same update
/// switches, and rollback still returns to the old build.
#[test]
fn a_v080_basalt_update_checks_the_servers_python_against_uv_lock() {
    let Some(py) = test_python() else {
        eprintln!("no Python here: the v0.8.0 lock-file update regression is skipped");
        return;
    };
    let venv = tempfile::tempdir().unwrap();
    let venv_dir = venv.path().join("venv");
    let made = std::process::Command::new(&py).args(["-m", "venv", "--without-pip"]).arg(&venv_dir).output().is_ok_and(|o| o.status.success());
    if !made {
        eprintln!("python -m venv is not available: the v0.8.0 lock-file update regression is skipped");
        return;
    }
    let (python, site) = if cfg!(windows) {
        (venv_dir.join("Scripts").join("python.exe"), venv_dir.join("Lib").join("site-packages"))
    } else {
        let site = std::fs::read_dir(venv_dir.join("lib")).unwrap().flatten().map(|e| e.path().join("site-packages")).find(|p| p.is_dir()).unwrap();
        (venv_dir.join("bin").join("python"), site)
    };
    std::fs::create_dir_all(&site).unwrap();
    let deps = [("jinja2", "3.1.6"), ("markupsafe", "3.0.3"), ("numpy", "2.5.3"), ("pillow", "12.3.0"), ("pypdf", "7.0.1"), ("psutil", "7.2.2"), ("pyyaml", "6.0.3"), ("regex", "2026.9.10"), ("tqdm", "4.70.1")];
    let dep_names = deps.iter().map(|(n, _)| format!("{{ name = \"{n}\" }}")).collect::<Vec<_>>().join(", ");
    let mut lock = format!("version = 1\n\n[[package]]\nname = \"basalt\"\nversion = \"0\"\nsource = {{ virtual = \".\" }}\ndependencies = [{dep_names}]\n");
    for (n, v) in deps {
        lock.push_str(&format!("\n[[package]]\nname = \"{n}\"\nversion = \"{v}\"\n"));
    }
    let (_t, lib, fake) = setup();
    let old = lib.build_dir(EngineId::Basalt, "v0.6.2-cuda13");
    write_engine_json(&old, "basalt", "v0.6.2", "src/bin/basalt.exe", "src/bin", serde_json::json!({
        "runtime_dir": "root:runtime", "converter_dir": "root:converter", "python": python.to_string_lossy()
    }));
    fake.publish(BASALT, "v0.8.0", vec![basalt_lock_zip("v0.8.0", 2, &lock)]);
    let u = fake.updater_with_converter_zip(&lib, "v0.8.0", Some(converter_zip_for_python("v0.8.0")));
    let rep = u.update(EngineId::Basalt, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Failed, "{}: {:?}", rep.message, rep.failed_step);
    assert_eq!(rep.failed_step.as_deref(), Some("switch"), "{:?}", rep.failed_step);
    assert!(rep.message.contains("still active") && rep.message.contains("lacks jinja2") && rep.message.contains("pypdf") && rep.message.contains("uv.lock"), "{}", rep.message);
    assert_eq!(active(&lib, EngineId::Basalt), "v0.6.2");
    assert_eq!(dirs(&lib, EngineId::Basalt), ["v0.6.2-cuda13"], "no half-made build is left behind");

    // Repair the Python environment the way a person would (`uv sync --locked` installs the pinned packages); no Plinth
    // data was moved or changed by the failed update, so the same update now succeeds and rollback still works.
    for (name, version) in deps {
        let d = site.join(format!("{name}-{version}.dist-info"));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("METADATA"), format!("Metadata-Version: 2.1\nName: {name}\nVersion: {version}\n")).unwrap();
    }
    let u = fake.updater_with_converter_zip(&lib, "v0.8.0", Some(converter_zip_for_python("v0.8.0")));
    let rep = u.update(EngineId::Basalt, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}: {:?}", rep.message, rep.failed_step);
    assert_eq!(active(&lib, EngineId::Basalt), "v0.8.0");
    assert_eq!(dirs(&lib, EngineId::Basalt), ["v0.6.2-cuda13", "v0.8.0-cuda13"]);
    let smoke = rep.smoke.as_ref().expect("the start-up test ran");
    assert!(smoke.steps.iter().any(|s| s.name == "converter" && s.ok), "{:?}", smoke.steps);
    assert!(smoke.steps.iter().any(|s| s.name == "serve_python" && s.ok && s.detail.contains("9 packages")), "{:?}", smoke.steps);
    assert_eq!(u.rollback(EngineId::Basalt, false).unwrap().to, "v0.6.2");
}

// ---- a build in the library is reused only when it is what the trusted install wrote ----------------

const POLY_NEW_DIR: &str = "0.1.66+2b4f42c5-cuda13";

/// PolyStrata updated, then gone back: the new build is in the library, not active. Returns its folder.
fn poly_updated_and_back(lib: &Library, fake: &Fake) -> (Updater, PathBuf) {
    publish_poly(fake, "v0.2.20-poly.13", "2b4f42c548a8bd87");
    let u = fake.updater(lib);
    let rep = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}", rep.message);
    let new = lib.build_dir(EngineId::Polystrata, POLY_NEW_DIR);
    assert!(plinth_engines::build_manifest::verify(&new).is_ok(), "the trusted install wrote a manifest the folder matches");
    u.rollback(EngineId::Polystrata, false).unwrap();
    assert_eq!(active(lib, EngineId::Polystrata), "0.1.66");
    (u, new)
}

#[test]
fn a_build_that_is_not_as_its_manifest_says_is_not_reused_and_the_release_is_installed_again() {
    type Tamper = fn(&Path);
    let tampers: [(&str, Tamper); 5] = [
        ("a file changed", |d| std::fs::write(d.join("strata-vision.exe"), b"not the engine").unwrap()),
        ("a file added", |d| std::fs::write(d.join("extra.dll"), b"x").unwrap()),
        ("a file removed", |d| std::fs::remove_file(d.join("version.txt")).unwrap()),
        ("the manifest missing", |d| std::fs::remove_file(d.join(plinth_engines::build_manifest::MANIFEST_FILE)).unwrap()),
        ("the manifest not JSON", |d| std::fs::write(d.join(plinth_engines::build_manifest::MANIFEST_FILE), b"{not json").unwrap()),
    ];
    for (what, tamper) in tampers {
        let (_t, lib, fake) = setup();
        let (u, new) = poly_updated_and_back(&lib, &fake);
        tamper(&new);
        assert!(plinth_engines::build_manifest::verify(&new).is_err(), "{what}");
        let hits = fake.dl_hits();
        let rep = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
        assert_eq!(rep.outcome, UpdateOutcome::Updated, "{what}: {}", rep.message);
        assert!(fake.dl_hits() > hits, "{what}: the release is downloaded and checked again");
        assert!(rep.downloaded_bytes > 0 || fake.dl_hits() > hits, "{what}");
        // the folder is the verified one again, and the folder that was put aside is gone
        assert!(plinth_engines::build_manifest::verify(&new).is_ok(), "{what}");
        assert!(!new.join("extra.dll").exists(), "{what}");
        assert_eq!(std::fs::read_to_string(new.join("version.txt")).unwrap(), "v0.2.20-poly.13", "{what}");
        assert_eq!(dirs(&lib, EngineId::Polystrata), [POLY_NEW_DIR, "0.1.66-cuda13"], "{what}");
        assert_eq!(active(&lib, EngineId::Polystrata), "0.1.66+2b4f42c5", "{what}");
    }
}

#[test]
fn a_build_that_is_as_its_manifest_says_is_reused_without_a_download() {
    let (_t, lib, fake) = setup();
    let (u, _new) = poly_updated_and_back(&lib, &fake);
    let hits = fake.dl_hits();
    let rep = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::SwitchedToExisting, "{}", rep.message);
    assert_eq!(fake.dl_hits(), hits);
    assert_eq!(active(&lib, EngineId::Polystrata), "0.1.66+2b4f42c5");
}

#[test]
fn a_build_that_was_put_in_the_library_by_hand_is_never_the_update_even_with_the_same_version() {
    for mode in ["hardlinked", "referenced"] {
        let (_t, lib, fake) = setup();
        // a hand-made folder with the name and version the update would install, no manifest and no update record
        let by_hand = lib.build_dir(EngineId::Basalt, "v0.7.2-cuda13");
        let old = lib.build_dir(EngineId::Basalt, "v0.6.2-cuda13");
        std::fs::create_dir_all(by_hand.join("src").join("bin")).unwrap();
        std::fs::write(by_hand.join("src").join("bin").join("basalt.exe"), engine_exe()).unwrap();
        std::fs::write(by_hand.join("MINE.txt"), "mine").unwrap();
        write_engine_json_mode(&by_hand, "basalt", "v0.7.2", mode, "src/bin/basalt.exe", "src/bin", serde_json::json!({}));
        plinth_engines::active::write(&lib, EngineId::Basalt, "v0.6.2-cuda13", None, "test").unwrap();
        assert!(old.is_dir());
        fake.publish(BASALT, "v0.7.2", vec![basalt_zip("v0.7.2", 2)]);
        let u = fake.updater_with_converter(&lib, "v0.7.2");
        let rep = u.update(EngineId::Basalt, &UpdateOptions::default(), &NoProgress).unwrap();
        assert_eq!(rep.outcome, UpdateOutcome::Failed, "{mode}: {}", rep.message);
        assert!(rep.message.contains("by hand"), "{mode}: {}", rep.message);
        assert_eq!(fake.dl_hits(), 0, "{mode}: nothing is downloaded for a target that cannot be used");
        // neither used nor touched
        assert_eq!(active(&lib, EngineId::Basalt), "v0.6.2", "{mode}");
        assert_eq!(std::fs::read_to_string(by_hand.join("MINE.txt")).unwrap(), "mine", "{mode}");
        assert!(!by_hand.join(plinth_engines::build_manifest::MANIFEST_FILE).exists(), "{mode}");
        assert_eq!(dirs(&lib, EngineId::Basalt), ["v0.6.2-cuda13", "v0.7.2-cuda13"], "{mode}");
    }
}

// ---- rollback: which earlier builds may be started again ---------------------------------------

/// The refusal of a rollback as its code, the build it is about and the reason. `active_now` is the build that has to stay active.
fn rollback_refusal(u: &Updater, lib: &Library, active_now: &str, what: &str) -> (plinth_core::msg::Code, String, String) {
    match u.rollback(EngineId::Polystrata, false) {
        Err(plinth_engines::Error::Refused { code, message, params }) => {
            assert_eq!(active(lib, EngineId::Polystrata), active_now, "{what}: nothing was switched");
            (code, params["build"].as_str().unwrap_or("").to_string(), format!("{message} | {}", params["why"].as_str().unwrap_or("")))
        }
        other => panic!("{what}: the rollback must be refused with a code, got {other:?}"),
    }
}

#[test]
fn a_rollback_refuses_an_earlier_build_that_has_a_manifest_it_cannot_use() {
    use plinth_core::msg::Code;
    type Tamper = fn(&Path);
    let tampers: [(&str, Tamper, &str); 4] = [
        ("not JSON", |d| std::fs::write(d.join(plinth_engines::build_manifest::MANIFEST_FILE), b"{not json").unwrap(), "not valid JSON"),
        (
            "another schema",
            |d| {
                let p = d.join(plinth_engines::build_manifest::MANIFEST_FILE);
                let mut v: serde_json::Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
                v["schema"] = serde_json::json!(2);
                std::fs::write(&p, serde_json::to_vec(&v).unwrap()).unwrap();
            },
            "schema 2",
        ),
        ("a file changed", |d| std::fs::write(d.join("strata-vision.exe"), b"not the engine").unwrap(), "strata-vision.exe was changed"),
        (
            "a manifest of another build",
            |d| {
                let p = d.join(plinth_engines::build_manifest::MANIFEST_FILE);
                let mut v: serde_json::Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
                v["version"] = serde_json::json!("v9.9.9");
                std::fs::write(&p, serde_json::to_vec(&v).unwrap()).unwrap();
            },
            "its manifest is for version v9.9.9",
        ),
    ];
    for (what, tamper, why) in tampers {
        let (_t, lib, fake) = setup();
        let (u, new) = poly_updated_and_back(&lib, &fake);
        let record = engine_build::install_record(&new).expect("the update wrote an install record");
        assert_eq!(record.manifest, Some(true), "{what}: the update's record says it wrote the manifest");
        tamper(&new);
        let (code, build, text) = rollback_refusal(&u, &lib, "0.1.66", what);
        assert_eq!(code, Code::RollbackBuildUntrusted, "{what}");
        assert_eq!(build, "0.1.66+2b4f42c5", "{what}");
        assert!(text.contains(why), "{what}: {text}");
        assert!(text.contains("not what Plinth installed"), "{what}: {text}");
    }
}

#[test]
fn a_rollback_refuses_a_missing_manifest_on_a_record_that_says_one_was_written() {
    use plinth_core::msg::Code;
    let (_t, lib, fake) = setup();
    let (u, new) = poly_updated_and_back(&lib, &fake);
    let record = engine_build::install_record(&new).expect("the update wrote an install record");
    assert_eq!(record.manifest, Some(true), "every update writes the field that says the manifest was written");
    std::fs::remove_file(new.join(plinth_engines::build_manifest::MANIFEST_FILE)).unwrap();
    let (code, build, text) = rollback_refusal(&u, &lib, "0.1.66", "missing manifest");
    assert_eq!(code, Code::RollbackBuildUntrusted, "{text}");
    assert_eq!(build, "0.1.66+2b4f42c5");
    assert!(text.contains("its install record says an install manifest was written, and the folder has none"), "{text}");
}

#[test]
fn a_rollback_to_a_build_installed_before_manifests_existed_is_the_one_legacy_path() {
    let (_t, lib, fake) = setup();
    publish_poly(&fake, "v0.2.20-poly.13", "2b4f42c548a8bd87");
    let u = fake.updater(&lib);
    let rep = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}", rep.message);
    let old = lib.build_dir(EngineId::Polystrata, "0.1.66-cuda13");
    assert!(!old.join(plinth_engines::build_manifest::MANIFEST_FILE).exists(), "the stand-in old build predates manifests");
    assert!(plinth_engines::build_manifest::installed_before_manifests(&old).is_ok(), "an old record without the field is the legacy path");
    let back = u.rollback(EngineId::Polystrata, false).unwrap();
    assert_eq!(back.to, "0.1.66");
    // the new build it left behind has a manifest, and a rollback to it would be checked against it
    let new = lib.build_dir(EngineId::Polystrata, POLY_NEW_DIR);
    assert!(plinth_engines::build_manifest::verify(&new).is_ok());
    std::fs::write(new.join("strata-vision.exe"), b"tampered").unwrap();
    let (code, build, text) = rollback_refusal(&u, &lib, "0.1.66", "round trip");
    assert_eq!((code, build.as_str()), (plinth_core::msg::Code::RollbackBuildUntrusted, "0.1.66+2b4f42c5"), "{text}");
    assert!(text.contains("strata-vision.exe was changed"), "{text}");
}

/// An update with the stand-in PolyStrata release, after which a rollback goes to the old build; its install record is then
/// rewritten to `created_at` in the shape a build from before the manifest field has (no `manifest`).
fn poly_update_then_rewrite_old_record(lib: &Library, fake: &Fake, created_at: &str) -> Updater {
    publish_poly(fake, "v0.2.20-poly.13", "2b4f42c548a8bd87");
    let u = fake.updater(lib);
    let rep = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}", rep.message);
    let old = lib.build_dir(EngineId::Polystrata, "0.1.66-cuda13");
    write_engine_json_at(&old, "polystrata", "0.1.66", "downloaded", "strata-poly.exe", "", serde_json::json!({}), created_at, None);
    u
}

#[test]
fn a_rollback_refuses_an_install_record_without_a_valid_rfc3339_time() {
    use plinth_core::msg::Code;
    for bad in ["", " ", "not a time", "2026-12-07", "2026-12-07T05:15"] {
        let (_t, lib, fake) = setup();
        let u = poly_update_then_rewrite_old_record(&lib, &fake, bad);
        let (code, build, text) = rollback_refusal(&u, &lib, "0.1.66+2b4f42c5", bad);
        assert_eq!(code, Code::RollbackBuildUntrusted, "{bad:?}");
        assert_eq!(build, "0.1.66", "{bad:?}");
        assert!(text.contains("the install record time is not a valid RFC 3339 time"), "{bad:?}: {text}");
    }
}

#[test]
fn a_rollback_compares_the_install_time_and_refuses_a_record_from_after_the_manifest_feature() {
    use plinth_core::msg::Code;
    // one minute before the commit that added manifests is an old install; so is the same moment written with its own offset
    for before in ["2026-12-07T05:14:49Z", "2026-12-07T13:14:49+08:00", "2026-12-07T05:14:49.500Z"] {
        let (_t, lib, fake) = setup();
        let u = poly_update_then_rewrite_old_record(&lib, &fake, before);
        assert_eq!(u.rollback(EngineId::Polystrata, false).unwrap().to, "0.1.66", "{before}");
    }
    // the moment the feature landed and after it: refused
    for after in [plinth_engines::build_manifest::MANIFEST_SINCE, "2026-12-07T05:15:50Z", "2026-12-07T13:15:49+08:00"] {
        let (_t, lib, fake) = setup();
        let u = poly_update_then_rewrite_old_record(&lib, &fake, after);
        let (code, build, text) = rollback_refusal(&u, &lib, "0.1.66+2b4f42c5", after);
        assert_eq!((code, build.as_str()), (Code::RollbackBuildUntrusted, "0.1.66"), "{after}: {text}");
        assert!(text.contains("is not before the manifest feature"), "{after}: {text}");
    }
}

#[test]
fn a_rollback_refuses_a_record_that_says_a_manifest_was_written_whatever_its_time() {
    use plinth_core::msg::Code;
    // the field is decided first: an old, valid time does not make a record that claims a manifest an old install
    let (_t, lib, fake) = setup();
    publish_poly(&fake, "v0.2.20-poly.13", "2b4f42c548a8bd87");
    let u = fake.updater(&lib);
    u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
    let old = lib.build_dir(EngineId::Polystrata, "0.1.66-cuda13");
    write_engine_json_at(&old, "polystrata", "0.1.66", "downloaded", "strata-poly.exe", "", serde_json::json!({}), "2026-01-01T00:00:00.000Z", Some(true));
    let (code, build, text) = rollback_refusal(&u, &lib, "0.1.66+2b4f42c5", "field without manifest");
    assert_eq!((code, build.as_str()), (Code::RollbackBuildUntrusted, "0.1.66"), "{text}");
    assert!(text.contains("its install record says an install manifest was written, and the folder has none"), "{text}");
}

#[test]
fn consecutive_basalt_releases_require_no_client_pins() {
    let (_tmp, lib, fake) = setup();
    for tag in ["v1.8.4", "v1.9.0", "v1.9.1"] {
        let marker = if tag == "v1.9.1" { "incompatible" } else { tag };
        fake.publish(BASALT, tag, vec![basalt_zip(tag, 2), converter_zip(tag, marker, None)]);
        let u = fake.updater(&lib);
        assert!(u.check(EngineId::Basalt, true).update_available);
        let r = u.update(EngineId::Basalt, &UpdateOptions::default(), &NoProgress).unwrap();
        if marker == tag {
            assert_eq!(r.outcome, UpdateOutcome::Updated, "{}", r.message);
            assert_eq!(active(&lib, EngineId::Basalt), tag);
        } else {
            assert_eq!(r.outcome, UpdateOutcome::Failed);
            assert_eq!(active(&lib, EngineId::Basalt), "v1.9.0");
        }
    }
}

#[test]
fn consecutive_polystrata_releases_compare_release_not_internal_version() {
    let (_tmp, lib, fake) = setup();
    let u = fake.updater(&lib);
    for (tag, src) in [("v0.3.22-poly.20","9abcdef012345678"), ("v0.3.22-poly.21","8abcdef012345678")] {
        publish_poly(&fake, tag, src);
        assert!(u.check(EngineId::Polystrata, true).update_available);
        let r = u.update(EngineId::Polystrata, &UpdateOptions::default(), &NoProgress).unwrap();
        assert_eq!(r.outcome, UpdateOutcome::Updated, "{}", r.message);
        assert!(!u.check(EngineId::Polystrata, false).update_available);
    }
}

/// Opt-in, isolated live probe. Requires Python with converter dependencies and a working CUDA runtime on PATH.
/// No model or user library is opened. The previous build is the same disposable fixture as the offline tests.
#[test]
#[ignore = "downloads and executes upstream Basalt, requires PLINTH_PROBE_PYTHON"]
fn live_basalt_upgrade_and_rollback() {
    let (_tmp, lib, _fake) = setup();
    let old = lib.build_dir(EngineId::Basalt, "v0.6.2-cuda13");
    let python = std::env::var("PLINTH_PROBE_PYTHON").unwrap();
    write_engine_json(&old, "basalt", "v0.6.2", "src/bin/basalt.exe", "src/bin", serde_json::json!({
        "runtime_dir": "root:runtime", "converter_dir": "root:converter", "python": python
    }));
    std::fs::remove_file(old.join("runtime/cudart64_13.dll")).unwrap();
    let mut u = Updater::new(lib.clone(), &[], None).unwrap();
    if std::env::var_os("PLINTH_PROBE_USE_GH").is_some() {
        let output = std::process::Command::new("gh").args(["auth","token","--hostname","github.com"]).output().unwrap();
        assert!(output.status.success());
        let client = GithubClient::new(&lib, &[], None).unwrap().with_token(Some(String::from_utf8(output.stdout).unwrap().trim().into()));
        u = u.with_github(client);
    }
    let r = u.update(EngineId::Basalt, &UpdateOptions::default(), &NoProgress).unwrap();
    eprintln!("{} {:?}", r.message, r.smoke);
    assert_eq!(r.outcome, UpdateOutcome::Updated);
    let current = engine_build::installed_builds(&lib, EngineId::Basalt).remove(0);
    plinth_engines::build_manifest::verify(&current.root).unwrap();
    plinth_engines::basalt::BasaltAdapter::new(lib.clone()).pack_inputs(&current).unwrap();
    u.rollback(EngineId::Basalt, false).unwrap();
    assert_eq!(active(&lib, EngineId::Basalt), "v0.6.2");
}

#[test]
fn consecutive_strata_releases_check_the_feed_and_switch_only_after_startup() {
    let (_tmp, lib, fake) = setup();
    let old = lib.build_dir(EngineId::Strata, "0.1.77-cuda13");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("strata-q4-lite.exe"), engine_exe()).unwrap();
    write_engine_json(&old, "strata", "0.1.77", "strata-q4-lite.exe", "", serde_json::json!({}));
    let u = fake.updater(&lib);
    for version in ["0.3.90", "0.3.91"] {
        let exe = engine_exe();
        let names = ["strata.exe","strata-q4-lite.exe"];
        let receipt = serde_json::json!({"version":version,"backend":"cuda13","files":names.map(|path| serde_json::json!({"path":path,"bytes":exe.len(),"sha256":sha(&exe)}))});
        let mut archive = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(),flate2::Compression::fast()));
        for (name, bytes) in [(names[0],exe.clone()),(names[1],exe.clone()),("engine-component.json",receipt.to_string().into_bytes()),("version.txt",version.as_bytes().to_vec())] {
            let mut h = tar::Header::new_gnu();
            h.set_size(bytes.len() as u64);
            h.set_mode(0o755);
            h.set_cksum();
            archive.append_data(&mut h,name,&bytes[..]).unwrap();
        }
        let engine = archive.into_inner().unwrap().finish().unwrap();
        let control = zip_of(&[("python/python.exe",exe),("serve/server.py",vec![]),("tools/qwen4_split_gguf.py",vec![]),("tools/iq_pack.py",vec![]),("tools/strata_tokenizer.py",vec![]),("BUNDLE.json",b"{}".to_vec())]);
        let name = format!("strata-q4-lite-{version}-windows-x86_64-cuda-cuda13.tar.gz");
        let ctl = "strata-control-0.1.77-windows-x86_64.zip".to_string();
        let pkg = |n:&str, bytes:&[u8]| serde_json::json!({"shape":"q4_lite","platform":"windows-x86_64","url":n,"sha256":sha(bytes),"size":bytes.len(),"version":version});
        let feed = serde_json::json!({"shape_engines":{"packages":[pkg(&name,&engine)]},"control":{"packages":[pkg(&ctl,&control)]}});
        fake.publish("Niko1221/Strata", &format!("v{version}"), vec![(name,engine),(ctl,control),("strata-feed.json".into(),feed.to_string().into_bytes()),("make_profile.py".into(),format!("# {version}").into_bytes())]);
        let i = u.check(EngineId::Strata,true);
        assert!(i.update_available, "{i:?}");
        let r = u.update(EngineId::Strata, &UpdateOptions::default(), &NoProgress).unwrap();
        assert_eq!(r.outcome, UpdateOutcome::Updated, "{}", r.message);
        assert_eq!(active(&lib, EngineId::Strata),version);
        let build = &engine_build::installed_builds(&lib, EngineId::Strata)[0];
        assert_eq!(std::fs::read_to_string(build.components["control_dir"].join("tools/make_profile.py")).unwrap(), format!("# {version}"));
    }
    let builds = engine_build::installed_builds(&lib, EngineId::Strata);
    let prev = builds.iter().find(|b| b.build.version == "0.3.90").unwrap();
    assert_ne!(builds[0].components["control_dir"], prev.components["control_dir"]);
    let caps = prev.root.join("plinth-caps.json");
    let mut stale: serde_json::Value = serde_json::from_slice(&std::fs::read(&caps).unwrap()).unwrap();
    stale["key"]["exe_sha256"] = serde_json::json!("00".repeat(32));
    std::fs::write(&caps, stale.to_string()).unwrap();
    u.rollback(EngineId::Strata, false).unwrap();
    let restored = &engine_build::installed_builds(&lib, EngineId::Strata)[0];
    assert_eq!(restored.build.version, "0.3.90");
    assert_eq!(std::fs::read_to_string(restored.components["control_dir"].join("tools/make_profile.py")).unwrap(), "# 0.3.90");
    let record: serde_json::Value = serde_json::from_slice(&std::fs::read(caps).unwrap()).unwrap();
    assert_eq!(record["key"]["exe_sha256"], sha(&engine_exe()));
    let next_caps = builds[0].root.join("plinth-caps.json");
    std::fs::write(&next_caps, "{}").unwrap();
    let r = u.update(EngineId::Strata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(r.outcome, UpdateOutcome::SwitchedToExisting, "{}", r.message);
    let record: serde_json::Value = serde_json::from_slice(&std::fs::read(next_caps).unwrap()).unwrap();
    assert_eq!(record["key"]["exe_sha256"], sha(&engine_exe()));
}
