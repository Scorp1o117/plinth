//! Update, rollback and update-check tests against a local fake GitHub and a fake `llama-server`
//! (`examples/fake_llama_server.rs`, built by `cargo test`). Nothing leaves the machine.

mod common;

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::run_fake_engine;
use plinth_engines::adapter::NoProgress;
use plinth_engines::contract::fake::{FakeConfig, FakeEngine};
use plinth_engines::contract::{Engine, EngineBuild as ContractEngineBuild, ModelFormat, ModelRef as ContractModelRef, Prepared as ContractPrepared};
use plinth_engines::gateway::{Gateway, GatewayConfig};
use plinth_engines::host::{EngineHost, IfRunning, LoadOrigin, RunInfo};
use plinth_engines::instances::registry::InstanceStart;
use plinth_engines::instances::{EngineRef, Instance, InstanceRegistry, InstanceStore, LaunchParams, ModelRef as InstanceModelRef};
use plinth_engines::llama_cpp::{builds, LlamaCppAdapter};
use plinth_engines::supervisor::{InstanceState, StartOptions};
use plinth_engines::types::{Backend, BuildRef, Preset, PresetId, Tuning};
use plinth_engines::update::apply::exe_in_use;
use plinth_engines::update::github::{FetchOrigin, GithubClient};
use plinth_engines::update::{ChecksumTrust, IssueState, SmokeKind, UpdateOptions, UpdateOutcome, Updater};
use plinth_engines::*;
use sha2::{Digest, Sha256};

// ---- the fake server ---------------------------------------------------------------------------

#[derive(Default)]
struct St {
    api_hits: usize,
    limited: bool,
    /// serve damaged bytes for downloads
    corrupt: bool,
    /// leave the "digest" out of the asset list
    no_digest: bool,
    /// the build number of "latest"
    latest: u32,
    zips: HashMap<String, Vec<u8>>,
    /// downloads served
    dl_hits: usize,
    /// the Authorization header of every request that had one
    auth_seen: Vec<String>,
    /// serve these bytes for every download, whatever the metadata says
    dl_override: Option<Vec<u8>>,
    /// the host that download links in the metadata point to (a mirror shows github's own links)
    url_base: Option<String>,
    /// download links in the metadata that do not start with the official web address
    foreign_links: bool,
}

struct Fake {
    base: String,
    st: Arc<Mutex<St>>,
}

fn sha(b: &[u8]) -> String {
    hex::encode(Sha256::digest(b))
}

fn example_exe() -> PathBuf {
    // cargo puts examples in <target>/<profile>/examples; the test binary sits somewhere below <profile>.
    let me = std::env::current_exe().unwrap();
    for a in me.ancestors().skip(1) {
        let p = a.join("examples").join("fake_llama_server.exe");
        if p.is_file() {
            return p;
        }
    }
    panic!("fake_llama_server.exe was not found above {}: run `cargo test -p plinth-engines` (it builds the examples)", me.display());
}

/// A release zip holding the fake server for `build` in `mode`.
fn fake_zip(build: u32, mode: &str) -> Vec<u8> {
    fake_zip_salted(build, mode, "")
}

/// Same, with an extra file: the bytes (and so the digest) differ, the build still works.
fn fake_zip_salted(build: u32, mode: &str, salt: &str) -> Vec<u8> {
    let exe = std::fs::read(example_exe()).unwrap();
    let mut buf = Vec::new();
    {
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
        let o = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        w.start_file("llama-server.exe", o).unwrap();
        w.write_all(&exe).unwrap();
        w.start_file("fake.txt", o).unwrap();
        w.write_all(format!("build={build}\nmode={mode}\n").as_bytes()).unwrap();
        if !salt.is_empty() {
            w.start_file("salt.txt", o).unwrap();
            w.write_all(salt.as_bytes()).unwrap();
        }
        w.finish().unwrap();
    }
    buf
}

fn asset_name(build: u32) -> String {
    format!("llama-b{build}-bin-win-cpu-x64.zip")
}

fn release_json(base: &str, st: &St, path: &str) -> Option<String> {
    let base = st.url_base.as_deref().unwrap_or(base);
    let latest = st.latest;
    if path.ends_with("/releases?per_page=20") {
        let mut list = vec![serde_json::json!({"tag_name":"b999999","assets":[]})];
        for name in st.zips.keys() {
            let Some(tag) = name.split('-').nth(1) else { continue };
            if let Some(body) = release_json(base, st, &format!("/tags/{tag}")) {
                list.push(serde_json::from_str(&body).unwrap());
            }
        }
        return Some(serde_json::to_string(&list).unwrap());
    }
    if path.ends_with("/releases/latest") {
        return Some(
            serde_json::json!({
                "tag_name": "v9.9.9", "name": "v9.9.9", "html_url": "https://github.com/x/y/releases/tag/v9.9.9",
                "published_at": "2026-12-04T08:21:49Z", "prerelease": false,
                "body": format!("Big release.\n\n**Nightly build:** [b{latest}](https://github.com/x/y/releases/tag/b{latest})\n"),
                "assets": [{"name": "nightly-tag.txt", "size": 7, "browser_download_url": format!("{base}/dl/nightly-tag.txt")}]
            })
            .to_string(),
        );
    }
    let tag = path.rsplit('/').next()?;
    let build: u32 = tag.strip_prefix('b')?.parse().ok()?;
    let name = asset_name(build);
    let zip = st.zips.get(&name)?;
    Some(
        serde_json::json!({
            "tag_name": tag, "name": tag, "html_url": format!("https://github.com/x/y/releases/tag/{tag}"),
            "published_at": "2026-12-05T00:00:00Z", "prerelease": true, "body": "",
            "assets": [{"name": name, "size": zip.len(), "digest": if st.no_digest { serde_json::Value::Null } else { format!("sha256:{}", sha(zip)).into() },
                        "browser_download_url": if st.foreign_links { format!("http://evil.invalid/dl/{name}") } else { format!("{base}/dl/{name}") }}]
        })
        .to_string(),
    )
}

fn start_fake() -> Fake {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let st = Arc::new(Mutex::new(St { latest: 200, ..Default::default() }));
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
                let mut inm = None;
                let mut auth = None;
                loop {
                    let mut h = String::new();
                    if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                        break;
                    }
                    if let Some(v) = h.to_ascii_lowercase().strip_prefix("range:") {
                        range = v.trim().strip_prefix("bytes=").and_then(|v| v.split_once('-'))
                            .and_then(|(a,b)| Some((a.parse::<usize>().ok()?, b.parse::<usize>().ok())));
                    }
                    if let Some(v) = h.to_ascii_lowercase().strip_prefix("if-none-match:") {
                        inm = Some(v.trim().to_string());
                    }
                    if h.to_ascii_lowercase().starts_with("authorization:") {
                        auth = Some(h.split_once(':').map(|x| x.1.trim().to_string()).unwrap_or_default());
                    }
                }
                let mut path = first.split_whitespace().nth(1).unwrap_or("/").to_string();
                // a mirror is asked for `/<official url>`: drop the official host
                if let Some(rest) = path.strip_prefix("/http://") {
                    path = rest.find('/').map(|i| rest[i..].to_string()).unwrap_or_else(|| "/".into());
                }
                let mut st = st.lock().unwrap();
                if let Some(a) = auth {
                    st.auth_seen.push(a);
                }
                // github's own download address: .../releases/download/<tag>/<name>
                let file = if let Some(f) = path.strip_prefix("/dl/") {
                    Some(f.to_string())
                } else if path.contains("/releases/download/") {
                    path.rsplit('/').next().map(str::to_string)
                } else {
                    None
                };
                let (code, headers, body): (&str, String, Vec<u8>) = if let Some(file) = file {
                    if first.starts_with("GET") && st.zips.contains_key(&file) {
                        st.dl_hits += 1; // size probes (HEAD) and files this server does not have do not count
                    }
                    match st.zips.get(&file) {
                        Some(z) => {
                            let mut z = st.dl_override.clone().unwrap_or_else(|| z.clone());
                            if st.corrupt {
                                let m = z.len() / 2;
                                z[m] ^= 0xFF;
                            }
                            if let Some((start, end)) = range {
                                let last = z.len().saturating_sub(1);
                                let end = end.unwrap_or(last).min(last);
                                if start > end || z.is_empty() {
                                    ("416 Range Not Satisfiable", String::new(), vec![])
                                } else {
                                    ("206 Partial Content", format!("Content-Range: bytes {start}-{end}/{}\r\n", z.len()), z[start..=end].to_vec())
                                }
                            } else {
                                ("200 OK", String::new(), z)
                            }
                        }
                        None => ("404 Not Found", String::new(), vec![]),
                    }
                } else {
                    st.api_hits += 1;
                    if st.limited {
                        (
                            "403 Forbidden",
                            "x-ratelimit-remaining: 0\r\nx-ratelimit-reset: 4102444800\r\n".into(),
                            br#"{"message":"API rate limit exceeded"}"#.to_vec(),
                        )
                    } else {
                        match release_json(&base, &st, &path) {
                            Some(j) => {
                                let etag = format!("\"{}\"", sha(j.as_bytes()));
                                if inm.as_deref() == Some(etag.as_str()) {
                                    ("304 Not Modified", format!("etag: {etag}\r\n"), vec![])
                                } else {
                                    ("200 OK", format!("etag: {etag}\r\ncontent-type: application/json\r\n"), j.into_bytes())
                                }
                            }
                            None => ("404 Not Found", String::new(), br#"{"message":"Not Found"}"#.to_vec()),
                        }
                    }
                };
                let _ = write!(s, "HTTP/1.1 {code}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = s.write_all(&body);
            });
        }
    });
    Fake { base, st }
}

impl Fake {
    fn publish(&self, build: u32, mode: &str) {
        self.st.lock().unwrap().zips.insert(asset_name(build), fake_zip(build, mode));
    }
    fn dl_hits(&self) -> usize {
        self.st.lock().unwrap().dl_hits
    }
    fn hits(&self) -> usize {
        self.st.lock().unwrap().api_hits
    }
    fn updater(&self, lib: &Library) -> Updater {
        let gh = GithubClient::new(lib, &[], None).unwrap().with_bases(&self.base, &self.base).with_token(None);
        Updater::new(lib.clone(), &[], None).unwrap().with_github(gh).with_compat_tag("b100")
    }
}

/// Puts the fake build `build` into the library as an installed llama.cpp build.
fn install_fake(lib: &Library, build: u32) {
    let dest = lib.build_dir(EngineId::LlamaCpp, &format!("b{build}-cpu"));
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::copy(example_exe(), dest.join("llama-server.exe")).unwrap();
    std::fs::write(dest.join("fake.txt"), format!("build={build}\nmode=ok\n")).unwrap();
    std::fs::write(
        dest.join("engine.json"),
        serde_json::json!({"engine": "llama_cpp", "version": format!("b{build}"), "backend": "cpu", "commit": null,
            "mode": "downloaded", "external_dir": null, "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z"})
        .to_string(),
    )
    .unwrap();
}

fn setup(old: u32) -> (tempfile::TempDir, Library, Fake) {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    install_fake(&lib, old);
    (t, lib, start_fake())
}

fn active_version(lib: &Library) -> String {
    builds::installed(lib)[0].build.version.clone()
}

#[test]
#[ignore]
fn fake_engine_process() {
    run_fake_engine();
}

fn adopted_prepared(engine: &FakeEngine, dir: &std::path::Path) -> ContractPrepared {
    let model_file = dir.join("model-alpha.gguf");
    std::fs::write(&model_file, b"GGUF").unwrap();
    let build: ContractEngineBuild = engine.manifest().resolve(dir).unwrap();
    ContractPrepared {
        build,
        model: ContractModelRef { name: "contract-model".into(), format: ModelFormat::Gguf, files: vec![model_file], companions: Vec::new(), total_bytes: 4 },
        options: LaunchOptions {
            alias: Some("alpha".into()),
            context: Some(512),
            tuning: Tuning { devices: Some(hardware::Devices::Cpu), ..Default::default() },
            ..Default::default()
        },
        artifacts: BTreeMap::new(),
        fingerprint: "0".repeat(64),
    }
}

fn adopted_definition(alias: &str) -> Instance {
    Instance::new(
        alias,
        None,
        EngineRef::no_build_selected(EngineId::LlamaCpp),
        InstanceModelRef { sha256: None, library_id: "owner/repo/rev/model.gguf".into(), name: "model.gguf".into(), size_bytes: 4, shards: 1 },
        LaunchParams::default(),
    )
}

fn adopted_run_info(alias: &str, port: u16) -> RunInfo {
    RunInfo {
        engine: EngineId::LlamaCpp,
        build: BuildRef { engine: EngineId::LlamaCpp, version: "b100".into(), backend: Backend::Cpu },
        commit: None,
        model_name: "model.gguf".into(),
        model_path: PathBuf::from("model.gguf"),
        model_library_id: None,
        options: LaunchOptions::default(),
        preset: PresetId::Balanced,
        hardware: HardwareFacts::default(),
        origin: LoadOrigin::Manual,
        port,
        alias: alias.into(),
        instance: alias.into(),
        ready_ms: 0,
        generation: 0,
    }
}

async fn adopt_fake(host: &Arc<EngineHost>, lib: &Library) -> (InstanceRegistry, u16, u32) {
    let store = InstanceStore::new(lib);
    let model = lib.root().join("models/owner/repo/rev/model.gguf");
    std::fs::create_dir_all(model.parent().unwrap()).unwrap();
    std::fs::write(model, b"GGUF").unwrap();
    store.put(&adopted_definition("alpha")).unwrap();
    let reg = InstanceRegistry::new(store, Arc::new(port::PortRegistry::new()));
    let dir = lib.root().join("adopted-fixture");
    std::fs::create_dir_all(&dir).unwrap();
    let helper = plinth_engines::contract::fake::helper_executable();
    let engine: Arc<dyn Engine> = Arc::new(FakeEngine::with_config(helper.clone(), FakeConfig { graceful_stop: false, ..Default::default() }));
    let prepared = adopted_prepared(&FakeEngine::new(helper), &dir);
    let runner = reg.runner_handle("alpha").await.unwrap();
    let events = runner.subscribe();
    let out = reg.start("alpha", InstanceStart {
        engine,
        prepared: &prepared,
        preset: &Preset { id: PresetId::Balanced, label: "Balanced".into(), summary: "test".into() },
        hw: &HardwareFacts::default(),
        locks: vec![],
        ready_timeout: Some(Duration::from_secs(20)),
        poll_interval: Some(Duration::from_millis(25)),
    }).await.unwrap();
    let port = out.port.unwrap();
    let pid = out.pid.unwrap();
    let generation = runner.token().generation;
    host.set_adopted_registry(Some(reg.clone()));
    assert!(host.adopt_runner_run(adopted_run_info("alpha", port), generation, runner, events).is_some());
    (reg, port, pid)
}

/// An adopted update stops the exact runner before build work and never prunes the pinned old
/// build that the desktop may need to restart or roll back to.
#[tokio::test(flavor = "multi_thread")]
async fn adopted_update_preserves_the_old_build_for_restart() {
    let (_t, lib, fake) = setup(100);
    fake.publish(200, "ok");
    let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), ..Default::default() }).await.unwrap();
    let host = Arc::new(EngineHost::new(lib.clone(), gw));
    let (_reg, _port, pid) = adopt_fake(&host, &lib).await;
    let result = host.update_engine(&fake.updater(&lib), EngineId::LlamaCpp, &UpdateOptions::default(), IfRunning::StopUpdateRestart, &NoProgress).await.unwrap();
    assert_eq!(result.update.as_ref().unwrap().outcome, UpdateOutcome::Updated);
    assert_eq!(active_version(&lib), "b200");
    assert!(lib.build_dir(EngineId::LlamaCpp, "b100-cpu").is_dir(), "the old pinned build survives for an adopted restart or rollback");
    assert!(host.adopted_run().is_none(), "the exact adopted runner stopped before updating");
    assert!(!plinth_engines::job::process_alive(pid));
}

fn dirs(lib: &Library) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(lib.engines_dir(EngineId::LlamaCpp))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

fn add_tiny_model(lib: &Library) {
    let d = lib.root().join("models").join("org").join("repo");
    std::fs::create_dir_all(&d).unwrap();
    let mut bytes = b"GGUF".to_vec();
    bytes.extend(3u32.to_le_bytes());
    bytes.extend(2u64.to_le_bytes());
    bytes.extend(0u64.to_le_bytes());
    for (name,offset) in [("a.weight",0u64),("b.weight",64)] {
        bytes.extend((name.len() as u64).to_le_bytes());
        bytes.extend(name.as_bytes());
        bytes.extend(2u32.to_le_bytes());
        bytes.extend(4u64.to_le_bytes());
        bytes.extend(4u64.to_le_bytes());
        bytes.extend(0u32.to_le_bytes());
        bytes.extend(offset.to_le_bytes());
    }
    bytes.resize(4096,0);
    std::fs::write(d.join("tiny.gguf"), bytes).unwrap();
}

// ---- checks -------------------------------------------------------------------------------------

#[test]
fn check_reports_versions_caches_for_a_day_and_uses_etags() {
    let (_t, lib, fake) = setup(100);
    fake.publish(200, "ok");
    let u = fake.updater(&lib);

    let i = u.check(EngineId::LlamaCpp, false);
    assert_eq!(i.installed_version.as_deref(), Some("b100"));
    assert_eq!(i.latest_version.as_deref(), Some("b200"));
    assert_eq!(i.latest_release.as_deref(), Some("v9.9.9"));
    assert_eq!(i.release_notes_url.as_deref(), Some("https://github.com/x/y/releases/tag/v9.9.9"));
    assert!(i.update_available && i.sha256_published);
    assert_eq!(i.download_bytes, Some(fake_zip(200, "ok").len() as u64));
    assert_eq!(i.source, Some(FetchOrigin::Network));
    let hits = fake.hits();
    assert_eq!(hits, 3, "stable, numbered builds and the stable build assets");

    // within 24 hours nothing is asked
    let again = u.check(EngineId::LlamaCpp, false);
    assert_eq!(again.source, Some(FetchOrigin::Cache));
    assert_eq!(fake.hits(), hits);
    assert_eq!(again.latest_version, i.latest_version);

    // a forced check sends the ETag and the server says "not modified"
    let forced = u.check(EngineId::LlamaCpp, true);
    assert_eq!(forced.source, Some(FetchOrigin::NotModified));
    assert_eq!(fake.hits(), hits + 3);
    assert_eq!(forced.latest_version.as_deref(), Some("b200"));
}

#[test]
fn compat_data_is_flagged_older_only_when_the_build_is_newer() {
    let (_t, lib, fake) = setup(100);
    fake.publish(200, "ok");
    let i = fake.updater(&lib).check(EngineId::LlamaCpp, false);
    let c = i.compat_data.unwrap();
    assert_eq!(c.pinned_tag, "b100");
    assert!(c.older_than_latest);
    assert!(c.message.contains("b200"));

    let (_t2, lib2, fake2) = setup(100);
    fake2.publish(200, "ok");
    let gh = GithubClient::new(&lib2, &[], None).unwrap().with_bases(&fake2.base, &fake2.base);
    let u = Updater::new(lib2.clone(), &[], None).unwrap().with_github(gh).with_compat_tag("b200");
    assert!(!u.check(EngineId::LlamaCpp, false).compat_data.unwrap().older_than_latest);
}

#[test]
fn rate_limit_uses_the_saved_answer_and_then_says_so_in_plain_words() {
    let (_t, lib, fake) = setup(100);
    fake.publish(200, "ok");
    let u = fake.updater(&lib);
    u.check(EngineId::LlamaCpp, false);
    fake.st.lock().unwrap().limited = true;
    let i = u.check(EngineId::LlamaCpp, true);
    assert_eq!(i.source, Some(FetchOrigin::StaleCache));
    assert_eq!(i.latest_version.as_deref(), Some("b200"));
    assert!(i.note.as_deref().unwrap().contains("request limit"), "{:?}", i.note);
    // the limited source is now left alone until its limit resets
    let hits = fake.hits();
    u.check(EngineId::LlamaCpp, true);
    assert_eq!(fake.hits(), hits, "no request while the limit has not reset");

    // nothing saved at all: a sentence, not a crash
    let (_t2, lib2, fake2) = setup(100);
    fake2.st.lock().unwrap().limited = true;
    let i2 = fake2.updater(&lib2).check(EngineId::LlamaCpp, false);
    assert!(i2.latest_version.is_none());
    assert!(i2.problem.as_deref().unwrap().contains("GitHub could not be reached"), "{:?}", i2.problem);
}

// ---- updates ------------------------------------------------------------------------------------

#[test]
fn update_installs_beside_the_old_build_tests_it_and_switches() {
    let (_t, lib, fake) = setup(100);
    fake.publish(200, "ok");
    let rep = fake.updater(&lib).update(EngineId::LlamaCpp, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}", rep.message);
    assert_eq!(rep.from.as_deref(), Some("b100"));
    assert_eq!(rep.to.as_deref(), Some("b200"));
    assert_eq!(rep.smoke.as_ref().unwrap().kind, SmokeKind::VersionAndHealth, "no model in the library");
    assert!(rep.smoke.as_ref().unwrap().passed);
    assert_eq!(dirs(&lib), vec!["active.json", "b100-cpu", "b200-cpu"], "old build kept, no staging folder left");
    assert_eq!(active_version(&lib), "b200");
    assert_eq!(rep.previous_build.as_deref(), Some("b100-cpu"));
    assert!(rep.message.contains("rollback"));
    // the record of where it came from
    let j: serde_json::Value = serde_json::from_slice(&std::fs::read(lib.build_dir(EngineId::LlamaCpp, "b200-cpu").join("engine.json")).unwrap()).unwrap();
    assert_eq!(j["source"]["release"], "v9.9.9");
    assert_eq!(j["version"], "b200");
    // the archive is cleaned up and the report is on disk
    assert!(!lib.downloads_dir().join(asset_name(200)).exists());
    assert!(rep.log_dir.unwrap().join("report.json").is_file());

    // a second call has nothing to do
    let again = fake.updater(&lib).update(EngineId::LlamaCpp, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(again.outcome, UpdateOutcome::AlreadyLatest);
}

/// A version Plinth cannot compare with the newest build (the `unknown` of a build whose banner it cannot read, a
/// version of another kind) is neither an update nor a downgrade. The check does not offer one and the update does
/// not make one: nothing is downloaded, no build is switched, and the installed build stays as it is. Naming the
/// build with `--to` is the way out, and stays the person's own decision.
#[test]
fn a_version_that_cannot_be_compared_is_neither_updated_nor_rolled_back() {
    let (_t, lib, fake) = setup(100);
    fake.publish(200, "ok");
    // the installed build says a version Plinth cannot compare (as `detect_static` does for a build it cannot read)
    std::fs::write(
        lib.build_dir(EngineId::LlamaCpp, "b100-cpu").join("engine.json"),
        serde_json::json!({"engine": "llama_cpp", "version": "unknown", "backend": "cpu", "commit": null,
            "mode": "downloaded", "external_dir": null, "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z"})
        .to_string(),
    )
    .unwrap();
    let u = fake.updater(&lib);

    // the check offers nothing
    let i = u.check(EngineId::LlamaCpp, false);
    assert_eq!(i.installed_version.as_deref(), Some("unknown"));
    assert!(!i.update_available, "an uncomparable version is not an update");

    // and the update refuses before anything is fetched: no download, no switch, no staging folder
    let hits = fake.dl_hits();
    let rep = u.update(EngineId::LlamaCpp, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Failed, "{}", rep.message);
    assert_eq!(rep.failed_step.as_deref(), Some("lookup"));
    assert_eq!(rep.result.code, plinth_core::msg::Code::UpdateVersionUncomparable, "{}", rep.message);
    assert_eq!(rep.downloaded_bytes, 0);
    assert_eq!(fake.dl_hits(), hits, "nothing was downloaded");
    assert_eq!(dirs(&lib), vec!["b100-cpu"], "no staging folder, no new build");
    assert_eq!(active_version(&lib), "unknown");
    assert!(rep.message.contains("cannot be compared") && rep.message.contains("--to"), "{}", rep.message);

    // the build the person names is still installed: an explicit choice is not an automatic decision
    let rep = u.update(EngineId::LlamaCpp, &UpdateOptions { to: Some("b200".into()), ..Default::default() }, &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}", rep.message);
    assert_eq!(active_version(&lib), "b200");
}

/// The journey requirement: a mainland network reaches no `api.github.com` and no `github.com`, but a mirror serves
/// the bytes. The build the *signed* engine list names is then a complete, trusted target — and the update installs it
/// without ever asking GitHub for a checksum.
#[test]
fn an_update_from_the_signed_engine_list_installs_with_no_api_and_no_github() {
    use plinth_engines::engine_manifest::{AssetEntry, Doc, EngineSection, SCHEMA, VersionSection};
    let (_t, lib, fake) = setup(100);
    fake.publish(200, "ok");
    add_tiny_model(&lib);
    let zip = fake_zip(200, "ok");
    let doc = Doc {
        schema: SCHEMA,
        sequence: 3,
        generated_at: "2026-01-01T00:00:00Z".into(),
        expires_at: Some("2099-01-01T00:00:00Z".into()),
        next_keys: vec![],
        engines: [(
            "llama_cpp".to_string(),
            EngineSection {
                versions: vec![VersionSection {
                    version: "b200".into(),
                    release: Some("v9.9.9".into()),
                    assets: vec![AssetEntry { name: asset_name(200), size: zip.len() as u64, sha256: sha(&zip) }],
                }],
            },
        )]
        .into_iter()
        .collect(),
    };
    // api.github.com and github.com do not answer; the mirror (the fake server) does, and carries the signed list
    let dead = "http://127.0.0.1:9";
    let mirrors = vec![fake.base.clone()];
    let gh = GithubClient::new(&lib, &mirrors, None).unwrap().with_bases(dead, &fake.base).with_token(None);
    let u = Updater::new(lib.clone(), &mirrors, None).unwrap().with_github(gh).with_signed_manifest(doc);

    let i = u.check(EngineId::LlamaCpp, true);
    assert_eq!(i.latest_version.as_deref(), Some("b200"), "the signed list answered the check: {:?}", i.problem);
    assert_eq!(i.checksum_trust, Some(ChecksumTrust::SignedManifest));
    assert!(i.update_available);

    let rep = u.update(EngineId::LlamaCpp, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}", rep.message);
    assert_eq!(rep.checksum_trust, Some(ChecksumTrust::SignedManifest));
    assert_eq!(active_version(&lib), "b200");
    assert!(fake.dl_hits() >= 1, "the bytes came from the mirror");
    // the install record says where the checksum came from
    let j: serde_json::Value = serde_json::from_slice(&std::fs::read(lib.build_dir(EngineId::LlamaCpp, "b200-cpu").join("engine.json")).unwrap()).unwrap();
    assert!(j["source"]["assets"][0]["trust"].as_str().is_some_and(|t| t == "signed_manifest"), "{j}");
}

/// Every source that was asked names itself when no checksum could be had: a mirror-only answer plus a silent
/// `api.github.com` plus a signed list that does not carry the file is a sentence with three parts, not "can't verify".
#[test]
fn an_update_on_a_blocked_network_says_which_sources_it_asked_and_what_each_said() {
    use plinth_engines::engine_manifest::{Doc, SCHEMA};
    let (_t, lib, fake) = setup(100);
    fake.publish(200, "ok");
    // the metadata comes from the mirror but carries no digest, and api.github.com is a dead address
    fake.st.lock().unwrap().no_digest = true;
    let dead = "http://127.0.0.1:9";
    let mirrors = vec![fake.base.clone()];
    let gh = GithubClient::new(&lib, &mirrors, None).unwrap().with_bases(dead, &fake.base).with_token(None);
    // a signed list that is valid but lists nothing
    let empty = Doc { schema: SCHEMA, sequence: 1, generated_at: "2026-01-01T00:00:00Z".into(), expires_at: None, next_keys: vec![], engines: Default::default() };
    let u = Updater::new(lib.clone(), &mirrors, None).unwrap().with_github(gh).with_signed_manifest(empty);
    let rep = u.update(EngineId::LlamaCpp, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Failed);
    assert_eq!(rep.failed_step.as_deref(), Some("verify"), "{}", rep.message);
    let m = &rep.message;
    assert!(m.contains("signed engine list") && m.contains("api.github.com"), "{m}");
    assert!(m.contains(&asset_name(200)), "the file that could not be checked is named: {m}");
    assert!(!m.contains("Can't verify"), "the old dead end is gone: {m}");
    assert_eq!(active_version(&lib), "b100");
    assert_eq!(fake.dl_hits(), 0, "nothing was downloaded");
}

#[test]
fn update_with_a_small_model_loads_it_and_chats() {
    let (_t, lib, fake) = setup(100);
    fake.publish(200, "ok");
    add_tiny_model(&lib);
    let rep = fake.updater(&lib).update(EngineId::LlamaCpp, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}", rep.message);
    let s = rep.smoke.unwrap();
    assert_eq!(s.kind, SmokeKind::Model);
    assert_eq!(s.model.as_deref(), Some("tiny.gguf"));
    let steps: Vec<_> = s.steps.iter().map(|x| x.name.as_str()).collect();
    assert_eq!(steps, vec!["version", "ready", "chat"]);
}

#[test]
fn a_damaged_download_keeps_the_old_build_active() {
    let (_t, lib, fake) = setup(100);
    fake.publish(200, "ok");
    fake.st.lock().unwrap().corrupt = true;
    let rep = fake.updater(&lib).update(EngineId::LlamaCpp, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Failed);
    assert_eq!(rep.failed_step.as_deref(), Some("download"));
    assert!(rep.message.contains("did not match GitHub's checksum"), "{}", rep.message);
    assert!(rep.message.contains("b100 is still active"), "{}", rep.message);
    assert_eq!(dirs(&lib), vec!["b100-cpu"], "nothing new, no active.json, no staging folder");
    assert_eq!(active_version(&lib), "b100");
    assert!(!lib.downloads_dir().join(asset_name(200)).exists(), "the bad file is not kept");
}

#[test]
fn a_build_that_fails_its_start_up_test_is_not_used() {
    for (mode, expect) in [("crash", "stopped by itself"), ("noversion", "printed no version")] {
        let (_t, lib, fake) = setup(100);
        fake.publish(200, mode);
        let rep = fake.updater(&lib).update(EngineId::LlamaCpp, &UpdateOptions::default(), &NoProgress).unwrap();
        assert_eq!(rep.outcome, UpdateOutcome::Failed, "{mode}");
        assert_eq!(rep.failed_step.as_deref(), Some("smoke_test"));
        assert!(rep.message.contains(expect), "{mode}: {}", rep.message);
        assert!(!rep.smoke.unwrap().passed);
        assert_eq!(dirs(&lib), vec!["b100-cpu"], "{mode}");
        assert_eq!(active_version(&lib), "b100");
    }
}

#[test]
fn a_failing_chat_with_a_model_is_a_failure_too() {
    let (_t, lib, fake) = setup(100);
    add_tiny_model(&lib);
    fake.publish(200, "bad_chat");
    let rep = fake.updater(&lib).update(EngineId::LlamaCpp, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Failed);
    assert!(rep.message.contains("chat request with an error"), "{}", rep.message);
    assert_eq!(active_version(&lib), "b100");
}

#[test]
fn a_zip_that_says_it_is_another_build_is_refused() {
    let (_t, lib, fake) = setup(100);
    // announced as b200, but the program inside reports b999
    fake.st.lock().unwrap().zips.insert(asset_name(200), fake_zip(999, "ok"));
    let rep = fake.updater(&lib).update(EngineId::LlamaCpp, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Failed);
    assert!(rep.message.contains("says it is b999, not the b200"), "{}", rep.message);
    assert_eq!(active_version(&lib), "b100");
}

#[test]
fn rollback_switches_back_and_forth() {
    let (_t, lib, fake) = setup(100);
    fake.publish(200, "ok");
    let u = fake.updater(&lib);
    assert!(u.rollback(EngineId::LlamaCpp, false).unwrap_err().to_string().contains("no earlier"));
    u.update(EngineId::LlamaCpp, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(active_version(&lib), "b200");
    let r = u.rollback(EngineId::LlamaCpp, false).unwrap();
    assert_eq!((r.from.as_str(), r.to.as_str()), ("b200", "b100"));
    assert_eq!(active_version(&lib), "b100");
    // the adapter honours the pointer
    let a = LlamaCppAdapter::new(lib.clone(), Arc::new(plinth_engines::download::RuntimeDownloader::new(lib.root()).unwrap()));
    assert_eq!(a.installed()[0].build.version, "b100");
    // and again forward
    u.rollback(EngineId::LlamaCpp, false).unwrap();
    assert_eq!(active_version(&lib), "b200");
    let builds = u.builds(EngineId::LlamaCpp);
    assert!(builds.iter().any(|b| b.folder == "b200-cpu" && b.active) && builds.iter().any(|b| b.folder == "b100-cpu" && b.previous));
}

#[test]
fn a_running_build_is_not_replaced_and_nothing_is_downloaded() {
    let (_t, lib, fake) = setup(100);
    fake.publish(200, "ok");
    let u = fake.updater(&lib);
    let exe = lib.build_dir(EngineId::LlamaCpp, "b100-cpu").join("llama-server.exe");
    let port = plinth_engines::supervisor::free_port().unwrap();
    let mut child = std::process::Command::new(&exe).args(["--port", &port.to_string(), "-m", "x"]).spawn().unwrap();
    std::thread::sleep(Duration::from_millis(400));
    assert!(exe_in_use(&exe), "a running program is seen as in use");
    let e = u.update(EngineId::LlamaCpp, &UpdateOptions::default(), &NoProgress).unwrap_err();
    assert!(matches!(e, Error::AlreadyRunning { .. }), "{e}");
    assert!(e.to_string().contains("already running (llama.cpp b100)"));
    assert!(!lib.downloads_dir().join(asset_name(200)).exists());
    assert_eq!(dirs(&lib), vec!["b100-cpu"]);
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(!exe_in_use(&exe));
    let rep = u.update(EngineId::LlamaCpp, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "failed step {:?}: {}; smoke: {:?}", rep.failed_step, rep.message, rep.smoke.as_ref().map(|s| (&s.failure, &s.steps)));
    // after the update the new build is the active one; while it runs, rollback is refused too
    let exe2 = lib.build_dir(EngineId::LlamaCpp, "b200-cpu").join("llama-server.exe");
    let mut child2 = std::process::Command::new(&exe2).args(["--port", &plinth_engines::supervisor::free_port().unwrap().to_string(), "-m", "x"]).spawn().unwrap();
    std::thread::sleep(Duration::from_millis(400));
    assert!(matches!(u.rollback(EngineId::LlamaCpp, false), Err(Error::AlreadyRunning { .. })));
    assert_eq!(active_version(&lib), "b200");
    child2.kill().unwrap();
    child2.wait().unwrap();
    // the caller can also say it is running
    fake.publish(100, "ok");
    let e = u.update(EngineId::LlamaCpp, &UpdateOptions { to: Some("100".into()), engine_running: true, ..Default::default() }, &NoProgress);
    assert!(matches!(e, Err(Error::AlreadyRunning { .. })));
}

#[test]
fn big_downloads_and_engines_without_a_build_are_refused_before_anything_starts() {
    let (_t, lib, fake) = setup(100);
    fake.publish(200, "ok");
    let u = fake.updater(&lib);
    let e = u.update(EngineId::LlamaCpp, &UpdateOptions { max_download_bytes: 1000, ..Default::default() }, &NoProgress).unwrap_err();
    assert!(e.to_string().contains("above the"), "{e}");
    // the other engines are updated too, but only from a build that is installed
    for e in [EngineId::Strata, EngineId::Polystrata, EngineId::Basalt] {
        assert!(matches!(u.update(e, &UpdateOptions::default(), &NoProgress), Err(Error::NoBuild { .. })), "{e:?}");
    }
    assert_eq!(dirs(&lib), vec!["b100-cpu"]);
}

/// b100 installed, b150 and b200 installed by verified updates (b200 active), nothing pruned.
fn two_updates(fake: &Fake, lib: &Library) {
    fake.publish(150, "ok");
    fake.publish(200, "ok");
    let keep = |to: &str| UpdateOptions { to: Some(to.into()), prune_old: false, ..Default::default() };
    for to in ["b150", "b200"] {
        let rep = fake.updater(lib).update(EngineId::LlamaCpp, &keep(to), &NoProgress).unwrap();
        assert_eq!(rep.outcome, UpdateOutcome::Updated, "{to}: {}", rep.message);
    }
    assert_eq!(active_version(lib), "b200");
}

fn to_b150() -> UpdateOptions {
    UpdateOptions { to: Some("b150".into()), prune_old: false, ..Default::default() }
}

fn engine_json(lib: &Library, dir: &str) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(lib.build_dir(EngineId::LlamaCpp, dir).join("engine.json")).unwrap()).unwrap()
}

#[test]
fn updating_to_a_build_an_update_installed_earlier_tests_and_switches_without_downloading() {
    let (_t, lib, fake) = setup(100);
    two_updates(&fake, &lib);
    let hits = fake.dl_hits();
    let rep = fake.updater(&lib).update(EngineId::LlamaCpp, &to_b150(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::SwitchedToExisting, "{}", rep.message);
    assert_eq!(rep.downloaded_bytes, 0);
    assert_eq!(fake.dl_hits(), hits, "nothing was downloaded");
    assert_eq!(active_version(&lib), "b150");
    // the record lists every file, so the next reuse can check them
    let j = engine_json(&lib, "b150-cpu");
    let files: Vec<&str> = j["source"]["files"].as_array().unwrap().iter().map(|f| f["path"].as_str().unwrap()).collect();
    assert!(files.contains(&"llama-server.exe") && files.contains(&"fake.txt"), "{files:?}");
}

#[test]
fn a_build_in_the_library_is_not_reused_when_its_record_or_files_do_not_check_out() {
    // each case damages b150 in one way, then asks for it; b200 stays active and nothing is downloaded
    type Damage = Box<dyn Fn(&Library)>;
    let cases: Vec<(&str, Damage, &str)> = vec![
        ("a file was added", Box::new(|lib: &Library| std::fs::write(lib.build_dir(EngineId::LlamaCpp, "b150-cpu").join("evil.dll"), b"x").unwrap()), "evil.dll"),
        ("a file was changed", Box::new(|lib: &Library| std::fs::write(lib.build_dir(EngineId::LlamaCpp, "b150-cpu").join("fake.txt"), b"build=150\nmode=other\n").unwrap()), "fake.txt"),
        ("a file was removed", Box::new(|lib: &Library| std::fs::remove_file(lib.build_dir(EngineId::LlamaCpp, "b150-cpu").join("fake.txt")).unwrap()), "fake.txt"),
        (
            "a mirror vouched for it",
            Box::new(|lib: &Library| {
                let p = lib.build_dir(EngineId::LlamaCpp, "b150-cpu").join("engine.json");
                let mut j = engine_json(lib, "b150-cpu");
                j["source"]["assets"][0]["trust"] = "mirror_only".into();
                std::fs::write(p, j.to_string()).unwrap();
            }),
            "download mirror",
        ),
        (
            "it came from another release",
            Box::new(|lib: &Library| {
                let p = lib.build_dir(EngineId::LlamaCpp, "b150-cpu").join("engine.json");
                let mut j = engine_json(lib, "b150-cpu");
                j["source"]["release"] = "v0.0.1".into();
                std::fs::write(p, j.to_string()).unwrap();
            }),
            "v0.0.1",
        ),
        (
            "the checksum in the record is not the release's",
            Box::new(|lib: &Library| {
                let p = lib.build_dir(EngineId::LlamaCpp, "b150-cpu").join("engine.json");
                let mut j = engine_json(lib, "b150-cpu");
                j["source"]["assets"][0]["sha256"] = "ab".repeat(32).into();
                std::fs::write(p, j.to_string()).unwrap();
            }),
            "size or checksum",
        ),
        (
            "it has no record of where it came from",
            Box::new(|lib: &Library| {
                let p = lib.build_dir(EngineId::LlamaCpp, "b150-cpu").join("engine.json");
                let mut j = engine_json(lib, "b150-cpu");
                j.as_object_mut().unwrap().remove("source");
                std::fs::write(p, j.to_string()).unwrap();
            }),
            "no record",
        ),
        (
            "it was imported by hand",
            Box::new(|lib: &Library| {
                let p = lib.build_dir(EngineId::LlamaCpp, "b150-cpu").join("engine.json");
                let mut j = engine_json(lib, "b150-cpu");
                j["mode"] = "hardlinked".into();
                std::fs::write(p, j.to_string()).unwrap();
            }),
            "imported or linked",
        ),
    ];
    for (name, damage, expect) in cases {
        let (_t, lib, fake) = setup(100);
        two_updates(&fake, &lib);
        let hits = fake.dl_hits();
        damage(&lib);
        let rep = fake.updater(&lib).update(EngineId::LlamaCpp, &to_b150(), &NoProgress).unwrap();
        assert_eq!(rep.outcome, UpdateOutcome::Failed, "{name}: {}", rep.message);
        assert_eq!(rep.failed_step.as_deref(), Some("verify"), "{name}");
        assert!(rep.message.contains("will not switch to it") && rep.message.contains(expect), "{name}: {}", rep.message);
        assert!(rep.smoke.is_none(), "{name}: the build was not even started");
        assert_eq!(active_version(&lib), "b200", "{name}");
        assert_eq!(fake.dl_hits(), hits, "{name}");
        assert!(lib.build_dir(EngineId::LlamaCpp, "b150-cpu").is_dir(), "{name}: the folder is left alone");
    }
}

#[test]
fn a_build_put_in_the_library_by_hand_is_not_switched_to_by_an_online_update() {
    let (_t, lib, fake) = setup(100);
    install_fake(&lib, 150); // an engine.json without a source record, like a manual copy
    fake.publish(150, "ok");
    plinth_engines::active::write(&lib, EngineId::LlamaCpp, "b100-cpu", None, "test").unwrap();
    let rep = fake.updater(&lib).update(EngineId::LlamaCpp, &to_b150(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Failed, "{}", rep.message);
    assert!(rep.message.contains("will not switch to it"), "{}", rep.message);
    assert_eq!(active_version(&lib), "b100");
}

#[test]
fn without_a_published_checksum_nothing_is_installed() {
    let (_t, lib, fake) = setup(100);
    fake.publish(200, "ok");
    fake.st.lock().unwrap().no_digest = true;
    let rep = fake.updater(&lib).update(EngineId::LlamaCpp, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Failed);
    assert_eq!(rep.failed_step.as_deref(), Some("verify"));
    // the sentence names what was asked, not one bare "can't verify"
    assert!(rep.message.contains("could not check the files of build b200"), "{}", rep.message);
    assert!(rep.message.contains("signed engine list") && rep.message.contains("api.github.com"), "{}", rep.message);
    assert_eq!(dirs(&lib), vec!["b100-cpu"]);
    assert!(!lib.downloads_dir().join(asset_name(200)).exists(), "nothing was downloaded");
}

// ---- stop, update, restart ------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn host_refuses_or_stops_updates_and_restarts_the_same_model() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    install_fake(&lib, 100);
    let fake = start_fake();
    fake.publish(200, "ok");
    let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), ..Default::default() }).await.unwrap();
    let host = EngineHost::new(lib.clone(), gw);
    let adapter = Arc::new(LlamaCppAdapter::new(lib.clone(), Arc::new(plinth_engines::download::RuntimeDownloader::new(lib.root()).unwrap())));
    let model_path = t.path().join("m.gguf");
    std::fs::write(&model_path, vec![0u8; 512]).unwrap();
    let model = ModelFiles { name: "m".into(), shards: vec![model_path], total_bytes: 512, facts: Default::default(), companions: vec![] };
    let start = StartOptions { ready_timeout: Duration::from_secs(30), poll_interval: Duration::from_millis(50) };
    host.switch_to(adapter.clone(), &model, &LaunchOptions::default(), PresetId::Balanced, &HardwareFacts::default(), &start, &NoProgress)
        .await
        .unwrap();
    let build_of = |port: u16| {
        let c = plinth_engines::download::http_client_builder().no_proxy().build().unwrap();
        async move { c.get(format!("http://127.0.0.1:{port}/health")).send().await.unwrap().json::<serde_json::Value>().await.unwrap()["build"].as_u64().unwrap() }
    };
    let port = host.supervisor.status().await.unwrap().port;
    assert_eq!(build_of(port).await, 100);

    // refuse
    let u = fake.updater(&lib);
    let e = host.update_engine(&u, EngineId::LlamaCpp, &UpdateOptions::default(), IfRunning::Refuse, &NoProgress).await.unwrap_err();
    assert!(matches!(e, Error::AlreadyRunning { .. }), "{e}");
    assert_eq!(active_version(&lib), "b100");
    assert!(host.supervisor.status().await.is_some(), "the model is still running");

    // stop, update, restart
    let r = host.update_engine(&u, EngineId::LlamaCpp, &UpdateOptions::default(), IfRunning::StopUpdateRestart, &NoProgress).await.unwrap();
    let rep = r.update.expect("update report");
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}", rep.message);
    assert_eq!(r.restarted, Some(true), "{:?}", r.restart_error);
    let st = host.supervisor.status().await.expect("running again");
    assert_eq!(st.state, InstanceState::Ready);
    assert_eq!(build_of(st.port).await, 200, "the restarted instance runs the new build");
    host.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_update_is_kept_only_when_the_model_restarts_on_it_otherwise_the_old_build_is_restored_and_restarted() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    install_fake(&lib, 100);
    let fake = start_fake();
    // the new build passes its own start-up test (no small model in this library, so version + server start),
    // but dies when it is asked to load a model
    fake.publish(200, "model_crash");
    let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), ..Default::default() }).await.unwrap();
    let host = EngineHost::new(lib.clone(), gw);
    let adapter = Arc::new(LlamaCppAdapter::new(lib.clone(), Arc::new(plinth_engines::download::RuntimeDownloader::new(lib.root()).unwrap())));
    let model_path = t.path().join("m.gguf");
    std::fs::write(&model_path, vec![0u8; 512]).unwrap();
    let model = ModelFiles { name: "m".into(), shards: vec![model_path], total_bytes: 512, facts: Default::default(), companions: vec![] };
    let start = StartOptions { ready_timeout: Duration::from_secs(30), poll_interval: Duration::from_millis(50) };
    let launch = LaunchOptions { context: Some(2048), alias: Some("kept-alias".into()), ..LaunchOptions::default() };
    host.switch_to(adapter, &model, &launch, PresetId::Balanced, &HardwareFacts::default(), &start, &NoProgress).await.unwrap();
    let build_of = |port: u16| {
        let c = plinth_engines::download::http_client_builder().no_proxy().build().unwrap();
        async move { c.get(format!("http://127.0.0.1:{port}/health")).send().await.unwrap().json::<serde_json::Value>().await.unwrap()["build"].as_u64().unwrap() }
    };
    // this library has never switched builds, so there is no pointer: the old build is simply the newest one
    assert!(plinth_engines::active::read(&lib, EngineId::LlamaCpp).is_none());
    assert_eq!(build_of(host.supervisor.status().await.unwrap().port).await, 100);

    let u = fake.updater(&lib);
    let r = host.update_engine(&u, EngineId::LlamaCpp, &UpdateOptions::default(), IfRunning::StopUpdateRestart, &NoProgress).await.unwrap();

    // the restart on the new build failed, and that result is kept
    assert_eq!(r.restarted, Some(false));
    assert!(r.restart_error.is_some());
    // the update is not kept: the report says where it failed, and the old build is the active one again
    let rep = r.update.expect("the update report is kept");
    assert_eq!((rep.outcome, rep.failed_step.as_deref()), (UpdateOutcome::Failed, Some("restart")), "{}", rep.message);
    assert_eq!(rep.active_version.as_deref(), Some("b100"));
    assert_eq!(rep.to.as_deref(), Some("b200"));
    assert!(rep.message.contains("did not start on it"), "{}", rep.message);
    assert_eq!(active_version(&lib), "b100");
    // the update's pointer is gone: the old build is named as the active one, with nothing before it
    assert_eq!(plinth_engines::active::read(&lib, EngineId::LlamaCpp).map(|p| (p.active, p.previous)), Some(("b100-cpu".to_string(), None)), "the old pointer is back");
    assert_eq!(r.rolled_back, Some(true), "{:?}", r.rollback_error);
    // the model runs again, on the old build, with the settings it had
    assert_eq!((r.old_build_restarted, r.old_build_restart_error.as_deref()), (Some(true), None));
    let st = host.supervisor.status().await.expect("the model runs again");
    assert_eq!(st.state, InstanceState::Ready);
    assert_eq!(build_of(st.port).await, 100, "on the old build");
    let run = host.running().unwrap();
    assert_eq!((run.options.context, run.alias.as_str()), (Some(2048), "kept-alias"));
    // the new build stays in the library for a later try
    assert!(lib.build_dir(EngineId::LlamaCpp, "b200-cpu").exists());
    host.shutdown().await;
}
// ---- known issues ---------------------------------------------------------------------------------

/// A host with a llama.cpp model running on build `old`, and the library it runs from.
async fn host_with_model(t: &tempfile::TempDir, lib: &Library) -> (EngineHost, Arc<LlamaCppAdapter>) {
    let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), ..Default::default() }).await.unwrap();
    let host = EngineHost::new(lib.clone(), gw);
    let adapter = Arc::new(LlamaCppAdapter::new(lib.clone(), Arc::new(plinth_engines::download::RuntimeDownloader::new(lib.root()).unwrap())));
    let model_path = t.path().join("m.gguf");
    std::fs::write(&model_path, vec![0u8; 512]).unwrap();
    let model = ModelFiles { name: "m".into(), shards: vec![model_path], total_bytes: 512, facts: Default::default(), companions: vec![] };
    let start = StartOptions { ready_timeout: Duration::from_secs(30), poll_interval: Duration::from_millis(50) };
    host.switch_to(adapter.clone(), &model, &LaunchOptions::default(), PresetId::Balanced, &HardwareFacts::default(), &start, &NoProgress).await.unwrap();
    (host, adapter)
}

#[tokio::test(flavor = "multi_thread")]
async fn an_update_stops_only_the_instance_the_person_agreed_to_stop() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    install_fake(&lib, 100);
    let fake = start_fake();
    fake.publish(200, "ok");
    let (host, _adapter) = host_with_model(&t, &lib).await;
    let u = fake.updater(&lib);
    let seen = host.running().expect("the model runs").generation;

    // an instance that is not the one that was shown (an auto-load that started during the check, a model somebody else
    // started since) is refused under the lock: not stopped, nothing downloaded, nothing switched
    let e = host.update_engine(&u, EngineId::LlamaCpp, &UpdateOptions::default(), IfRunning::StopIfGeneration(seen + 7), &NoProgress).await.unwrap_err();
    assert!(matches!(e, Error::AlreadyRunning { .. }), "{e}");
    assert_eq!(host.running().map(|r| r.generation), Some(seen), "the model still runs, untouched");
    assert!(host.supervisor.status().await.is_some_and(|s| s.state == InstanceState::Ready));
    assert_eq!(active_version(&lib), "b100");
    assert!(!lib.downloads_dir().join(asset_name(200)).exists() && !lib.build_dir(EngineId::LlamaCpp, "b200-cpu").exists(), "nothing was downloaded or installed");
    // and "no confirmation" means refuse, whatever runs
    let e = host.update_engine(&u, EngineId::LlamaCpp, &UpdateOptions::default(), IfRunning::Refuse, &NoProgress).await.unwrap_err();
    assert!(matches!(e, Error::AlreadyRunning { .. }), "{e}");

    // the instance that was shown is stopped, updated and started again
    let r = host.update_engine(&u, EngineId::LlamaCpp, &UpdateOptions::default(), IfRunning::StopIfGeneration(seen), &NoProgress).await.unwrap();
    assert_eq!(r.update.as_ref().map(|u| u.outcome), Some(UpdateOutcome::Updated), "{:?}", r.update.map(|u| u.message));
    assert_eq!(r.restarted, Some(true));
    assert_eq!(active_version(&lib), "b200");
    host.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn old_builds_are_deleted_after_the_model_runs_on_the_new_one_and_not_when_it_does_not() {
    // Builds b100, b110, b120 (active, b110 before it); the model runs on b120.
    let setup_host = |t: &tempfile::TempDir| {
        let lib = Library::new(t.path().join("lib"));
        for b in [100, 110, 120] {
            install_fake(&lib, b);
        }
        plinth_engines::active::write(&lib, EngineId::LlamaCpp, "b120-cpu", Some("b110-cpu"), "test").unwrap();
        lib
    };

    // 1. the model does not start on the new build: the old pointer is back, and the build it names as "previous" is still there
    let t = tempfile::tempdir().unwrap();
    let lib = setup_host(&t);
    let fake = start_fake();
    fake.publish(200, "model_crash");
    let (host, _a) = host_with_model(&t, &lib).await;
    let seen = host.running().unwrap().generation;
    let r = host.update_engine(&fake.updater(&lib), EngineId::LlamaCpp, &UpdateOptions::default(), IfRunning::StopIfGeneration(seen), &NoProgress).await.unwrap();
    let rep = r.update.expect("report");
    assert_eq!((rep.outcome, r.rolled_back, r.old_build_restarted), (UpdateOutcome::Failed, Some(true), Some(true)), "{}", rep.message);
    assert!(rep.pruned.is_empty() && rep.reclaimed_bytes == 0, "nothing was pruned: {}", rep.message);
    assert_eq!(dirs(&lib), vec!["active.json", "b100-cpu", "b110-cpu", "b120-cpu", "b200-cpu"], "every build is still there");
    let p = plinth_engines::active::read(&lib, EngineId::LlamaCpp).unwrap();
    assert_eq!((p.active.as_str(), p.previous.as_deref()), ("b120-cpu", Some("b110-cpu")), "a rollback still has its build");
    host.shutdown().await;

    // 2. the model runs on the new build: now the old ones are pruned, and the report says so
    let t = tempfile::tempdir().unwrap();
    let lib = setup_host(&t);
    let fake = start_fake();
    fake.publish(200, "ok");
    let (host, _a) = host_with_model(&t, &lib).await;
    let seen = host.running().unwrap().generation;
    let r = host.update_engine(&fake.updater(&lib), EngineId::LlamaCpp, &UpdateOptions::default(), IfRunning::StopIfGeneration(seen), &NoProgress).await.unwrap();
    let rep = r.update.expect("report");
    assert_eq!((rep.outcome, r.restarted), (UpdateOutcome::Updated, Some(true)), "{}", rep.message);
    let mut removed: Vec<_> = rep.pruned.iter().map(|p| p.folder.as_str()).collect();
    removed.sort();
    assert_eq!(removed, vec!["b100-cpu", "b110-cpu"], "{}", rep.message);
    assert!(rep.reclaimed_bytes > 0 && rep.message.contains("Removed 2 older build"), "{}", rep.message);
    assert_eq!(dirs(&lib), vec!["active.json", "b120-cpu", "b200-cpu"], "the active build and the one a rollback returns to stay");
    host.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rollback_stops_only_the_instance_the_person_agreed_to_stop_and_the_host_checks_it() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    for b in [100, 120] {
        install_fake(&lib, b);
    }
    plinth_engines::active::write(&lib, EngineId::LlamaCpp, "b120-cpu", Some("b100-cpu"), "test").unwrap();
    let fake = start_fake();
    let (host, _adapter) = host_with_model(&t, &lib).await;
    let u = fake.updater(&lib);
    let seen = host.running().expect("the model runs").generation;

    // no confirmation, or a confirmation that belongs to another instance: refused under the lock, nothing stopped or switched
    for refused in [IfRunning::Refuse, IfRunning::StopIfGeneration(seen + 7)] {
        let e = host.rollback_engine(&u, EngineId::LlamaCpp, refused).await.unwrap_err();
        assert!(matches!(e, Error::AlreadyRunning { .. }), "{e}");
        assert_eq!(host.running().map(|r| r.generation), Some(seen), "the model still runs");
        assert_eq!(active_version(&lib), "b120");
    }
    // the instance that was confirmed is stopped, and the engine goes back to the earlier build; the model is not started again
    let r = host.rollback_engine(&u, EngineId::LlamaCpp, IfRunning::StopIfGeneration(seen)).await.unwrap();
    assert_eq!(r.to.as_str(), "b100");
    assert_eq!(active_version(&lib), "b100");
    assert!(host.running().is_none() && host.supervisor.status().await.is_none(), "the model is stopped and stays stopped");
    host.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_instance_number_is_never_given_twice_even_by_a_host_that_was_built_again() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    install_fake(&lib, 100);
    let (first, _a) = host_with_model(&t, &lib).await;
    let g1 = first.running().unwrap().generation;
    first.shutdown().await;
    let (second, _b) = host_with_model(&t, &lib).await;
    let g2 = second.running().unwrap().generation;
    assert_ne!(g1, g2, "a consent given to the first instance cannot match the second");
    second.shutdown().await;
}

// ---- known issues ---------------------------------------------------------------------------------

#[test]
fn basalt_check_marks_the_issue_fixed_when_the_newest_notes_mention_the_pull_request() {
    use plinth_engines::update::issues;
    let v = issues::all();
    let s = issues::evaluate(&v, EngineId::Basalt, None, Some("v0.7.1"), Some("Layer groups of 4 now handled (#1258)"));
    assert_eq!(s[0].state, IssueState::FixedUpstream);
    assert_eq!(s[0].badge_zh.as_deref(), Some("上游已修复"));
}

// ---- disk budget (PLINTH_MAX_NEW_BYTES) -----------------------------------------------------------

#[test]
fn an_update_over_the_disk_budget_is_refused_before_any_download() {
    let (_t, lib, fake) = setup(100);
    fake.publish(200, "ok");
    let zip_len = fake_zip(200, "ok").len() as u64;
    // room for the zip but not for the zip and what it unpacks to
    let b = plinth_runtime::budget::Budget::new(lib.root(), zip_len + 1000);
    let rep = fake.updater(&lib).with_budget(Some(b.clone())).update(EngineId::LlamaCpp, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Failed, "{}", rep.message);
    assert!(rep.message.contains("Disk budget"), "{}", rep.message);
    assert_eq!(active_version(&lib), "b100");
    assert_eq!(dirs(&lib), vec!["b100-cpu"], "no staging folder, no new build");
    assert!(!lib.downloads_dir().join(asset_name(200)).exists(), "nothing was downloaded");
    assert_eq!(b.used().unwrap(), 0);
}

#[test]
fn an_update_inside_the_disk_budget_counts_what_it_unpacks() {
    let (_t, lib, fake) = setup(100);
    fake.publish(200, "ok");
    let b = plinth_runtime::budget::Budget::new(lib.root(), 1 << 30);
    let rep = fake.updater(&lib).with_budget(Some(b.clone())).update(EngineId::LlamaCpp, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}", rep.message);
    let exe_len = std::fs::metadata(example_exe()).unwrap().len();
    assert!(b.used().unwrap() >= exe_len, "the unpacked server is counted: {}", b.used().unwrap());
}

// ---- who may vouch for a checksum -----------------------------------------------------------------

/// A library with b100, an honest "official" server and a "mirror" in front of it. Both start with
/// the same honest b200; tests change one of them.
fn mirror_setup() -> (tempfile::TempDir, Library, Fake, Fake) {
    let (t, lib, official) = setup(100);
    official.publish(200, "ok");
    let mirror = start_fake();
    mirror.publish(200, "ok");
    mirror.st.lock().unwrap().url_base = Some(official.base.clone());
    (t, lib, official, mirror)
}

fn mirror_updater(lib: &Library, official: &Fake, mirror: &Fake, token: Option<&str>) -> Updater {
    let gh = GithubClient::new(lib, &[mirror.base.clone()], None)
        .unwrap()
        .with_bases(&official.base, &official.base)
        .with_token(token.map(str::to_string));
    Updater::new(lib.clone(), &[], None).unwrap().with_github(gh).with_compat_tag("b100")
}

#[test]
fn a_mirror_with_a_forged_checksum_is_refused_when_github_answers() {
    let (_t, lib, official, mirror) = mirror_setup();
    // the mirror serves a different build of "b200" and a checksum that fits it
    mirror.st.lock().unwrap().zips.insert(asset_name(200), fake_zip_salted(200, "ok", "forged"));
    let u = mirror_updater(&lib, &official, &mirror, None);
    let rep = u.update(EngineId::LlamaCpp, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Failed, "{}", rep.message);
    assert_eq!(rep.failed_step.as_deref(), Some("verify"));
    assert!(rep.message.contains("different checksum"), "{}", rep.message);
    assert_eq!((official.dl_hits(), mirror.dl_hits()), (0, 0), "nothing was downloaded from anyone");
    assert_eq!(dirs(&lib), vec!["b100-cpu"]);
    assert_eq!(active_version(&lib), "b100");
}

#[test]
fn an_honest_mirror_delivers_the_bytes_and_github_vouches_for_them() {
    let (_t, lib, official, mirror) = mirror_setup();
    let u = mirror_updater(&lib, &official, &mirror, None);
    let info = u.check(EngineId::LlamaCpp, false);
    assert_eq!(info.latest_version.as_deref(), Some("b200"));
    let rep = u.update(EngineId::LlamaCpp, &UpdateOptions { prune_old: false, ..Default::default() }, &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}", rep.message);
    assert_eq!(rep.checksum_trust, Some(ChecksumTrust::GithubOfficial));
    assert_eq!((mirror.dl_hits(), official.dl_hits()), (1, 0), "bytes came from the mirror");
    let j: serde_json::Value = serde_json::from_slice(&std::fs::read(lib.build_dir(EngineId::LlamaCpp, "b200-cpu").join("engine.json")).unwrap()).unwrap();
    assert_eq!(j["source"]["assets"][0]["trust"], "github_official");
    assert_eq!(j["source"]["assets"][0]["sha256"], sha(&fake_zip(200, "ok")));
}

#[test]
fn honest_news_but_forged_bytes_from_the_mirror_are_not_installed() {
    let (_t, lib, official, mirror) = mirror_setup();
    mirror.st.lock().unwrap().dl_override = Some(fake_zip_salted(200, "ok", "forged"));
    let u = mirror_updater(&lib, &official, &mirror, None);
    // the checksum from github rejects the mirror's bytes; the download falls back to github's own address
    let rep = u.update(EngineId::LlamaCpp, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}", rep.message);
    assert!(mirror.dl_hits() >= 1 && official.dl_hits() >= 1, "{} {}", mirror.dl_hits(), official.dl_hits());
    assert!(!lib.build_dir(EngineId::LlamaCpp, "b200-cpu").join("salt.txt").exists(), "the forged files are not in the build");

    // when no address has the honest file, nothing is installed
    let (_t2, lib2, official2, mirror2) = mirror_setup();
    mirror2.st.lock().unwrap().dl_override = Some(fake_zip_salted(200, "ok", "forged"));
    official2.st.lock().unwrap().dl_override = Some(fake_zip_salted(200, "ok", "forged"));
    let rep = mirror_updater(&lib2, &official2, &mirror2, None).update(EngineId::LlamaCpp, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Failed, "{}", rep.message);
    assert_eq!(dirs(&lib2), vec!["b100-cpu"]);
    assert_eq!(active_version(&lib2), "b100");
    assert!(!lib2.downloads_dir().join(asset_name(200)).exists());
}
#[test]
fn when_only_a_mirror_vouches_nothing_is_downloaded_started_or_installed_and_there_is_no_way_to_confirm() {
    let (_t, lib, official, mirror) = mirror_setup();
    official.st.lock().unwrap().limited = true;
    let u = mirror_updater(&lib, &official, &mirror, None);

    let info = u.check(EngineId::LlamaCpp, true);
    assert_eq!(info.latest_version.as_deref(), Some("b200"));
    assert_eq!(info.checksum_trust, Some(ChecksumTrust::MirrorOnly));

    // asking again, however often, changes nothing: there is no option that installs a mirror-only build
    for _ in 0..2 {
        let rep = u.update(EngineId::LlamaCpp, &UpdateOptions::default(), &NoProgress).unwrap();
        assert_eq!(rep.outcome, UpdateOutcome::Failed, "{}", rep.message);
        assert_eq!(rep.failed_step.as_deref(), Some("verify"));
        assert!(rep.message.starts_with("Plinth could not check the files of build b200"), "{}", rep.message);
        assert!(rep.message.contains("api.github.com") && rep.message.contains("did not answer"), "{}", rep.message);
        assert!(rep.message.contains("plinth engine import"), "the manual way is named: {}", rep.message);
        assert!(!rep.message.contains("confirm"), "{}", rep.message);
        assert!(rep.smoke.is_none(), "the new build was never started");
        assert_eq!((official.dl_hits(), mirror.dl_hits()), (0, 0));
        assert_eq!(dirs(&lib), vec!["b100-cpu"]);
        assert_eq!(active_version(&lib), "b100");
    }
}

#[test]
fn a_file_with_no_checksum_anywhere_is_never_installed() {
    let (_t, lib, official, mirror) = mirror_setup();
    official.st.lock().unwrap().limited = true;
    mirror.st.lock().unwrap().no_digest = true;
    let u = mirror_updater(&lib, &official, &mirror, None);
    let rep = u.update(EngineId::LlamaCpp, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Failed, "{}", rep.message);
    assert_eq!(rep.failed_step.as_deref(), Some("verify"));
    assert!(rep.message.contains("could not check the files of build b200"), "{}", rep.message);
    assert_eq!(mirror.dl_hits(), 0);
}

#[test]
fn a_mirror_cannot_send_the_download_to_another_host() {
    let (_t, lib, official, mirror) = mirror_setup();
    mirror.st.lock().unwrap().foreign_links = true;
    let u = mirror_updater(&lib, &official, &mirror, None);
    let rep = u.update(EngineId::LlamaCpp, &UpdateOptions::default(), &NoProgress).unwrap();
    // the link in the mirror's answer is not used (it would fail on evil.invalid); github's own address is
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}", rep.message);
    assert_eq!(rep.checksum_trust, Some(ChecksumTrust::GithubOfficial));
    assert_eq!(mirror.dl_hits() + official.dl_hits(), 1);
}

#[test]
fn a_pinned_file_that_github_describes_differently_is_refused() {
    let (_t, lib, official) = setup(100);
    // b12971 is pinned in Plinth's data; this server's file of that name is something else
    official.publish(12971, "ok");
    let rep = official.updater(&lib).update(EngineId::LlamaCpp, &UpdateOptions { to: Some("12971".into()), ..Default::default() }, &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Failed, "{}", rep.message);
    assert_eq!(rep.failed_step.as_deref(), Some("verify"));
    assert!(rep.message.contains("pinned"), "{}", rep.message);
    assert_eq!(official.dl_hits(), 0);
    assert_eq!(dirs(&lib), vec!["b100-cpu"]);
}

#[test]
fn the_github_token_goes_to_github_and_never_to_a_mirror() {
    let (_t, lib, official, mirror) = mirror_setup();
    official.st.lock().unwrap().limited = true;
    let u = mirror_updater(&lib, &official, &mirror, Some("ghp_secret_token"));
    let _ = u.check(EngineId::LlamaCpp, true);
    let _ = u.update(EngineId::LlamaCpp, &UpdateOptions::default(), &NoProgress).unwrap();
    assert!(mirror.st.lock().unwrap().auth_seen.is_empty(), "the mirror must not see the token");
    assert!(
        official.st.lock().unwrap().auth_seen.iter().all(|a| a == "Bearer ghp_secret_token"),
        "{:?}",
        official.st.lock().unwrap().auth_seen
    );
    assert!(!official.st.lock().unwrap().auth_seen.is_empty(), "the checksum was asked from github with the token");
    assert!(!format!("{:?}", GithubClient::new(&lib, &[], None).unwrap().with_token(Some("ghp_secret_token".into()))).contains("ghp_secret_token"));
}

// ---- pruning old builds ---------------------------------------------------------------------------

fn install_imported(lib: &Library, build: u32, mode: &str, external: Option<&std::path::Path>) {
    let dest = lib.build_dir(EngineId::LlamaCpp, &format!("b{build}-cpu"));
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(
        dest.join("engine.json"),
        serde_json::json!({"engine": "llama_cpp", "version": format!("b{build}"), "backend": "cpu", "commit": null,
            "mode": mode, "external_dir": external, "imported_from": external, "created_at": "2026-01-01T00:00:00.000Z"})
        .to_string(),
    )
    .unwrap();
    if external.is_none() {
        std::fs::copy(example_exe(), dest.join("llama-server.exe")).unwrap();
    }
}

#[test]
fn after_an_update_older_builds_are_deleted_and_imported_ones_are_left() {
    let (t, lib, fake) = setup(120);
    install_fake(&lib, 100);
    install_fake(&lib, 110);
    // a build imported by reference from outside the library, older than all of them
    let outside = t.path().join("my-llama");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::copy(example_exe(), outside.join("llama-server.exe")).unwrap();
    std::fs::write(outside.join("keep.txt"), b"mine").unwrap();
    install_imported(&lib, 90, "referenced", Some(&outside));
    install_imported(&lib, 95, "hardlinked", None);
    plinth_engines::active::write(&lib, EngineId::LlamaCpp, "b120-cpu", None, "test").unwrap();
    fake.publish(200, "ok");

    let rep = fake.updater(&lib).update(EngineId::LlamaCpp, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}", rep.message);
    let removed: Vec<_> = rep.pruned.iter().map(|p| p.folder.as_str()).collect();
    let mut removed = removed;
    removed.sort();
    assert_eq!(removed, vec!["b100-cpu", "b110-cpu"], "{}", rep.message);
    assert!(rep.reclaimed_bytes > 0 && rep.reclaimed_bytes == rep.pruned.iter().map(|p| p.bytes).sum::<u64>());
    assert!(rep.message.contains("Removed 2 older build"), "{}", rep.message);
    assert_eq!(dirs(&lib), vec!["active.json", "b120-cpu", "b200-cpu", "b90-cpu", "b95-cpu"]);
    assert_eq!(active_version(&lib), "b200");
    assert_eq!(rep.previous_build.as_deref(), Some("b120-cpu"));
    assert!(outside.join("llama-server.exe").is_file() && outside.join("keep.txt").is_file(), "files outside the library are untouched");
}

#[test]
fn pruning_can_be_switched_off_and_a_failed_update_prunes_nothing() {
    let (_t, lib, fake) = setup(120);
    install_fake(&lib, 100);
    install_fake(&lib, 110);
    plinth_engines::active::write(&lib, EngineId::LlamaCpp, "b120-cpu", None, "test").unwrap();
    fake.publish(200, "ok");
    fake.st.lock().unwrap().corrupt = true;
    let rep = fake.updater(&lib).update(EngineId::LlamaCpp, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Failed);
    assert!(rep.pruned.is_empty());
    assert_eq!(dirs(&lib), vec!["active.json", "b100-cpu", "b110-cpu", "b120-cpu"]);

    fake.st.lock().unwrap().corrupt = false;
    let rep = fake.updater(&lib).update(EngineId::LlamaCpp, &UpdateOptions { prune_old: false, ..Default::default() }, &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}", rep.message);
    assert!(rep.pruned.is_empty() && rep.reclaimed_bytes == 0);
    assert_eq!(dirs(&lib), vec!["active.json", "b100-cpu", "b110-cpu", "b120-cpu", "b200-cpu"]);

    // the same rule on demand
    let p = fake.updater(&lib).prune_old_builds(EngineId::LlamaCpp).unwrap();
    let mut names: Vec<_> = p.removed.iter().map(|r| r.folder.as_str()).collect();
    names.sort();
    assert_eq!(names, vec!["b100-cpu", "b110-cpu"]);
    assert_eq!(dirs(&lib), vec!["active.json", "b120-cpu", "b200-cpu"]);
}

#[test]
fn a_running_old_build_is_not_deleted() {
    let (_t, lib, fake) = setup(120);
    install_fake(&lib, 100);
    install_fake(&lib, 110);
    plinth_engines::active::write(&lib, EngineId::LlamaCpp, "b120-cpu", None, "test").unwrap();
    fake.publish(200, "ok");
    // b110 is older than the active build and is running right now
    let exe = lib.build_dir(EngineId::LlamaCpp, "b110-cpu").join("llama-server.exe");
    let port = plinth_engines::supervisor::free_port().unwrap();
    let mut child = std::process::Command::new(&exe).args(["--port", &port.to_string(), "-m", "x"]).spawn().unwrap();
    std::thread::sleep(Duration::from_millis(400));
    let rep = fake.updater(&lib).update(EngineId::LlamaCpp, &UpdateOptions::default(), &NoProgress).unwrap();
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}", rep.message);
    assert_eq!(rep.pruned.iter().map(|p| p.folder.as_str()).collect::<Vec<_>>(), vec!["b100-cpu"]);
    assert_eq!(dirs(&lib), vec!["active.json", "b110-cpu", "b120-cpu", "b200-cpu"], "the running build is kept");
}
#[test]
fn an_update_counts_its_download_and_its_unpacking_against_the_budget_it_was_given() {
    let (_t, lib, fake) = setup(100);
    fake.publish(200, "ok");
    let zip_len = fake_zip(200, "ok").len() as u64;
    let exe_len = std::fs::metadata(example_exe()).unwrap().len();
    let b = plinth_runtime::budget::Budget::new(lib.root(), zip_len * 4);
    let rep = fake.updater(&lib).with_budget(Some(b.clone())).update(EngineId::LlamaCpp, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}", rep.message);
    // the zip the downloader wrote and the files the unpack wrote: both are in the injected budget, not only the unpack
    let used = b.used().unwrap();
    assert!(used >= zip_len + exe_len, "used {used}, zip {zip_len} + exe {exe_len}");
}

#[test]
fn an_update_cannot_claim_room_another_step_of_this_process_holds() {
    let (_t, lib, fake) = setup(100);
    fake.publish(200, "ok");
    let zip_len = fake_zip(200, "ok").len() as u64;
    let b = plinth_runtime::budget::Budget::new(lib.root(), zip_len * 4);
    // another step in this process has planned most of the room (it has written nothing yet)
    let held = b.begin("another step", zip_len * 2).unwrap();
    let rep = fake.updater(&lib).with_budget(Some(b.clone())).update(EngineId::LlamaCpp, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Failed, "{}", rep.message);
    assert!(rep.message.contains("Disk budget"), "{}", rep.message);
    assert_eq!(b.used().unwrap(), 0, "nothing was written");
    assert!(!lib.downloads_dir().join(asset_name(200)).exists(), "nothing was downloaded");
    assert_eq!(active_version(&lib), "b100");
    // the other step ends: the room is free again and the same update goes through
    drop(held);
    let rep = fake.updater(&lib).with_budget(Some(b.clone())).update(EngineId::LlamaCpp, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}", rep.message);
}

// ---- the restart after an update ------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_after_an_update_that_did_not_switch_keeps_the_build_the_person_pinned() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    install_fake(&lib, 90);
    install_fake(&lib, 100);
    let fake = start_fake();
    fake.publish(200, "ok");
    let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), ..Default::default() }).await.unwrap();
    let host = EngineHost::new(lib.clone(), gw);
    let adapter = Arc::new(LlamaCppAdapter::new(lib.clone(), Arc::new(plinth_engines::download::RuntimeDownloader::new(lib.root()).unwrap())));
    let model_path = t.path().join("m.gguf");
    std::fs::write(&model_path, vec![0u8; 512]).unwrap();
    let model = ModelFiles { name: "m".into(), shards: vec![model_path], total_bytes: 512, facts: Default::default(), companions: vec![] };
    let start = StartOptions { ready_timeout: Duration::from_secs(30), poll_interval: Duration::from_millis(50) };
    // the model runs on the OLDER build, which the person named
    let pinned = LaunchOptions { build: Some(BuildRef { engine: EngineId::LlamaCpp, version: "b90".into(), backend: Backend::Cpu }), ..LaunchOptions::default() };
    host.switch_to(adapter, &model, &pinned, PresetId::Balanced, &HardwareFacts::default(), &start, &NoProgress).await.unwrap();
    let build_of = |port: u16| {
        let c = plinth_engines::download::http_client_builder().no_proxy().build().unwrap();
        async move { c.get(format!("http://127.0.0.1:{port}/health")).send().await.unwrap().json::<serde_json::Value>().await.unwrap()["build"].as_u64().unwrap() }
    };
    assert_eq!(build_of(host.supervisor.status().await.unwrap().port).await, 90);

    // the update does not switch (the download is damaged, so the checksum refuses it): the model comes back as it was started, on b90, not on the default b100
    let u = fake.updater(&lib);
    fake.st.lock().unwrap().corrupt = true;
    let r = host.update_engine(&u, EngineId::LlamaCpp, &UpdateOptions::default(), IfRunning::StopUpdateRestart, &NoProgress).await.unwrap();
    assert_eq!(r.update.as_ref().map(|u| u.outcome), Some(UpdateOutcome::Failed), "{:?}", r.update.map(|u| u.message));
    assert_eq!((r.restarted, r.restart_error.as_deref()), (Some(true), None));
    let st = host.supervisor.status().await.expect("running again");
    assert_eq!(build_of(st.port).await, 90, "the build the person pinned");
    assert_eq!(host.running().unwrap().options.build.map(|b| b.version), Some("b90".to_string()));

    // an update that does switch moves the model to the new build, as before
    fake.st.lock().unwrap().corrupt = false;
    let r = host.update_engine(&u, EngineId::LlamaCpp, &UpdateOptions::default(), IfRunning::StopUpdateRestart, &NoProgress).await.unwrap();
    assert_eq!(r.update.as_ref().map(|u| u.outcome), Some(UpdateOutcome::Updated), "{:?}", r.update.map(|u| u.message));
    assert_eq!(r.restarted, Some(true), "{:?}", r.restart_error);
    assert_eq!(build_of(host.supervisor.status().await.unwrap().port).await, 200);
    host.shutdown().await;
}

/// The llama.cpp adapter that says every launch needs a conversion (as Basalt or Strata would when their files are not ready),
/// and counts the preparations that were started.
struct NeedsConversion {
    inner: Arc<LlamaCppAdapter>,
    prepared: std::sync::atomic::AtomicUsize,
}

impl EngineAdapter for NeedsConversion {
    fn id(&self) -> EngineId {
        self.inner.id()
    }
    fn probe_support(&self, hw: &HardwareFacts) -> Support {
        self.inner.probe_support(hw)
    }
    fn discover_existing(&self) -> Vec<FoundBuild> {
        self.inner.discover_existing()
    }
    fn discover_existing_readonly(&self) -> Vec<FoundBuild> {
        self.inner.discover_existing_readonly()
    }
    fn recommend_build(&self, hw: &HardwareFacts) -> Option<BuildRef> {
        self.inner.recommend_build(hw)
    }
    fn install(&self, version: &BuildRef, sink: &dyn plinth_engines::adapter::Progress) -> Result<InstalledBuild> {
        self.inner.install(version, sink)
    }
    fn import(&self, found: &FoundBuild, sink: &dyn plinth_engines::adapter::Progress) -> Result<InstalledBuild> {
        self.inner.import(found, sink)
    }
    fn installed(&self) -> Vec<InstalledBuild> {
        self.inner.installed()
    }
    fn presets(&self) -> Vec<Preset> {
        self.inner.presets()
    }
    fn plan(&self, model: &ModelFiles, opts: &LaunchOptions) -> Result<PrepPlan> {
        let mut p = self.inner.plan(model, opts)?;
        p.derived = Some(DerivedPlan { dir: PathBuf::from("derived"), fingerprint: "f".into(), state: "missing".into(), needs_bytes: 1, write_exact: true, written_bytes: 0, free_bytes: None, conversion_steps: vec!["convert".into()] });
        Ok(p)
    }
    fn prepare(&self, plan: &PrepPlan, sink: &dyn plinth_engines::adapter::Progress) -> Result<Prepared> {
        self.prepared.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.inner.prepare(plan, sink)
    }
    fn prepared_readonly(&self, plan: &PrepPlan) -> Result<Prepared> {
        self.inner.prepared_readonly(plan)
    }
    fn launch_spec(&self, prepared: &Prepared, preset: &Preset, hw: &HardwareFacts) -> LaunchSpec {
        self.inner.launch_spec(prepared, preset, hw)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_after_an_update_never_starts_a_conversion_nobody_approved() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    install_fake(&lib, 100);
    let fake = start_fake();
    fake.publish(200, "ok");
    let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), ..Default::default() }).await.unwrap();
    let host = EngineHost::new(lib.clone(), gw);
    let inner = Arc::new(LlamaCppAdapter::new(lib.clone(), Arc::new(plinth_engines::download::RuntimeDownloader::new(lib.root()).unwrap())));
    let adapter = Arc::new(NeedsConversion { inner, prepared: Default::default() });
    let model_path = t.path().join("m.gguf");
    std::fs::write(&model_path, vec![0u8; 512]).unwrap();
    let model = ModelFiles { name: "m".into(), shards: vec![model_path], total_bytes: 512, facts: Default::default(), companions: vec![] };
    let start = StartOptions { ready_timeout: Duration::from_secs(30), poll_interval: Duration::from_millis(50) };
    // the person's own start approved the conversion the plan named: it is prepared
    host.switch_to(adapter.clone(), &model, &LaunchOptions::default(), PresetId::Balanced, &HardwareFacts::default(), &start, &NoProgress).await.unwrap();
    assert_eq!(adapter.prepared.load(std::sync::atomic::Ordering::SeqCst), 1);

    // the restart after an update has approved nothing: its plan needs a conversion, so it does not prepare (nothing converts),
    // on the new build or, after the update is taken back, on the old one
    let r = host.update_engine(&fake.updater(&lib), EngineId::LlamaCpp, &UpdateOptions::default(), IfRunning::StopUpdateRestart, &NoProgress).await.unwrap();
    assert_eq!(r.restarted, Some(false));
    let why = r.restart_error.clone().unwrap_or_default();
    assert!(why.contains("does not start a conversion"), "{why}");
    assert_eq!(adapter.prepared.load(std::sync::atomic::Ordering::SeqCst), 1, "no preparation, so no conversion, was started by the update");
    assert_eq!(r.old_build_restarted, Some(false));
    assert!(host.supervisor.status().await.is_none(), "nothing runs: the model has to be started by the person");
    host.shutdown().await;
}

#[test]
fn numbered_builds_advance_beyond_a_stale_stable_pointer() {
    let (_t, lib, fake) = setup(13132);
    let u = fake.updater(&lib);
    for build in [13171, 13172] {
        fake.publish(build, "ok");
        fake.st.lock().unwrap().latest = 12977;
        let i = u.check(EngineId::LlamaCpp, true);
        assert_eq!(i.upstream_version.as_deref(), Some("b999999"));
        assert_eq!(i.latest_version, Some(format!("b{build}")));
        let rep = u.update(EngineId::LlamaCpp, &UpdateOptions::default(), &NoProgress).unwrap();
        assert_eq!(rep.outcome, UpdateOutcome::Updated, "{}", rep.message);
        assert_eq!(active_version(&lib), format!("b{build}"));
    }
}
