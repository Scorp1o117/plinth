//! An official Basalt release folder Plinth has never installed on this machine, checked against the official package
//! through the update chain's own sources (a local fake GitHub, nothing leaves the machine): two consecutive later
//! releases in a clean library, a package already on disk, a wrong package, a tampered folder, no network, and a cancel.
//!
//! Windows only: the release-folder route reads `bin/basalt.exe`, which is the Windows release layout.

#![cfg(windows)]

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use plinth_engines::adapter::{EngineAdapter, NoProgress, Progress, ProgressEvent};
use plinth_engines::basalt::BasaltAdapter;
use plinth_engines::engine_build;
use plinth_engines::update::github::GithubClient;
use plinth_engines::update::{ChecksumTrust, Updater};
use plinth_engines::{EngineId, Library};
use sha2::{Digest, Sha256};

const BASALT: &str = "jesdga95/basalt";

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

/// The official package of a stand-in release: the archive's own top folder, then the release layout the scan recognises.
fn release_zip(tag: &str) -> (String, Vec<u8>) {
    let top = format!("basalt-{tag}-windows-x64");
    let f = |n: &str| format!("{top}/{n}");
    (
        format!("{top}.zip"),
        zip_of(&[
            (&f("bin/basalt.exe"), std::fs::read(example("fake_basalt_release.exe")).unwrap()),
            (&f("bin/version.txt"), tag.as_bytes().to_vec()),
            (&f("serve/__init__.py"), b"".to_vec()),
            (&f("tools/model_file.py"), b"VERSION = 2\n".to_vec()),
            (&f("data/profiles/qwen4exp-40x256.prof"), b"profile".to_vec()),
            (&f("LICENSE"), b"licence".to_vec()),
        ]),
    )
}

/// The folder a person keeps: the package unpacked the way the install and the update unpack it.
fn unpack(package: &[u8], into: &Path) -> PathBuf {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(package)).unwrap();
    for i in 0..zip.len() {
        let mut e = zip.by_index(i).unwrap();
        if e.is_dir() {
            continue;
        }
        let name = e.name().unwrap().to_string();
        let Some((_, rest)) = name.split_once('/') else { continue };
        let dest = into.join(rest);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        let mut out = std::fs::File::create(&dest).unwrap();
        std::io::copy(&mut e, &mut out).unwrap();
    }
    into.to_path_buf()
}

// ---- the fake GitHub ---------------------------------------------------------------------------

#[derive(Default)]
struct St {
    /// (repo, tag) -> files; the newest tag published for a repo is its latest release.
    releases: HashMap<(String, String), Vec<(String, Vec<u8>)>>,
    latest: HashMap<String, String>,
    corrupt: bool,
    dl_hits: usize,
}

struct Fake {
    base: String,
    st: Arc<Mutex<St>>,
}

fn release_json(base: &str, st: &St, repo: &str, tag: &str) -> Option<String> {
    let files = st.releases.get(&(repo.to_string(), tag.to_string()))?;
    let assets: Vec<_> = files
        .iter()
        .map(|(n, b)| serde_json::json!({ "name": n, "size": b.len(), "digest": format!("sha256:{}", sha(b)), "browser_download_url": format!("{base}/dl/{repo}/{n}") }))
        .collect();
    Some(
        serde_json::json!({ "tag_name": tag, "name": tag, "html_url": format!("https://github.com/{repo}/releases/tag/{tag}"), "published_at": "2026-12-05T00:00:00Z", "prerelease": false, "body": "notes", "assets": assets })
            .to_string(),
    )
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
                loop {
                    let mut h = String::new();
                    if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                        break;
                    }
                }
                let path = first.split_whitespace().nth(1).unwrap_or("/").to_string();
                let mut st = st.lock().unwrap();
                let (code, body): (&str, Vec<u8>) = if let Some(rest) = path.strip_prefix("/dl/") {
                    if first.starts_with("GET") {
                        st.dl_hits += 1;
                    }
                    let (repo, name) = rest.rsplit_once('/').map(|(a, b)| (a.to_string(), b.to_string())).unwrap_or_default();
                    let found = st
                        .releases
                        .iter()
                        .find(|((r, _), files)| *r == repo && files.iter().any(|(n, _)| *n == name))
                        .and_then(|(_, files)| files.iter().find(|(n, _)| *n == name).map(|(_, b)| b.clone()));
                    match found {
                        Some(mut b) => {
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
                    let tag = match tail {
                        "latest" => st.latest.get(repo).cloned(),
                        t => t.strip_prefix("tags/").map(str::to_string),
                    };
                    match tag.and_then(|t| release_json(&base, &st, repo, &t)) {
                        Some(j) => ("200 OK", j.into_bytes()),
                        None => ("404 Not Found", br#"{"message":"Not Found"}"#.to_vec()),
                    }
                } else {
                    ("404 Not Found", vec![])
                };
                let _ = write!(s, "HTTP/1.1 {code}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = s.write_all(&body);
            });
        }
    });
    Fake { base, st }
}

impl Fake {
    fn publish(&self, repo: &str, tag: &str, files: Vec<(String, Vec<u8>)>) {
        let mut st = self.st.lock().unwrap();
        st.releases.insert((repo.into(), tag.into()), files);
        st.latest.insert(repo.into(), tag.into());
    }
    fn dl_hits(&self) -> usize {
        self.st.lock().unwrap().dl_hits
    }
    fn updater(&self, lib: &Library) -> Updater {
        let gh = GithubClient::new(lib, &[], None).unwrap().with_bases(&self.base, &self.base).with_token(None);
        Updater::new(lib.clone(), &[], None).unwrap().with_github(gh)
    }
    /// An updater whose addresses answer nothing (a closed port): the machine is offline.
    fn offline_updater(&self, lib: &Library) -> Updater {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let dead = format!("http://{}", l.local_addr().unwrap());
        drop(l);
        let gh = GithubClient::new(lib, &[], None).unwrap().with_bases(&dead, &dead).with_token(None);
        Updater::new(lib.clone(), &[], None).unwrap().with_github(gh)
    }
}

fn setup() -> (tempfile::TempDir, Library, Fake) {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    (t, lib, start_fake())
}

fn installed(lib: &Library) -> Vec<String> {
    let mut v: Vec<String> = engine_build::installed_builds(lib, EngineId::Basalt).into_iter().map(|b| b.build.version).collect();
    v.sort();
    v
}

// ---- the tests ---------------------------------------------------------------------------------

/// Two later official releases, one after the other, in a library that holds nothing: each is checked against its own
/// official package (the checksum comes from the chain), imported as the release the chain named, and listed.
#[test]
fn two_later_releases_are_verified_against_their_official_packages_and_imported() {
    let (t, lib, fake) = setup();
    let ad = BasaltAdapter::new(lib.clone());
    let u = fake.updater(&lib);
    for tag in ["v0.7.3", "v0.7.4"] {
        let (name, bytes) = release_zip(tag);
        fake.publish(BASALT, tag, vec![(name, bytes.clone())]);
        let folder = unpack(&bytes, &t.path().join(format!("basalt-{tag}-windows-x64")));
        // the scan knows nothing of this folder: no pin names it and no install record vouches for it
        if tag == "v0.7.3" {
            let scanning = BasaltAdapter::new(lib.clone()).with_scan_dir(t.path(), "a folder you added");
            assert!(scanning.discover_existing_readonly().is_empty(), "a folder nothing vouches for is not a build");
        }
        // the offer downloads nothing and says what fetching the package would transfer
        let before = fake.dl_hits();
        let offer = ad.official_offer(&u, &folder, Some(tag), None).unwrap();
        assert_eq!(offer.release(), tag);
        assert_eq!(offer.trust(), ChecksumTrust::GithubOfficial);
        assert!(!offer.package_ready());
        assert_eq!(offer.download_bytes(), bytes.len() as u64, "the traffic is the package's real size");
        assert_eq!(fake.dl_hits(), before, "the offer itself fetches nothing");
        let verified = ad.verify_official_folder(&u, &offer, &NoProgress).unwrap();
        assert!(fake.dl_hits() > before, "the package was fetched");
        assert_eq!(verified.version(), tag, "the version is the release the chain named, not the folder's name");
        assert_eq!(verified.files(), 6);
        let r = ad.import_official_folder(&verified, &NoProgress).unwrap_or_else(|e| panic!("{tag}: {e}"));
        assert_eq!(r.build.build.version, tag);
        assert!(r.notes.is_empty(), "the verified executable answered --version: {:?}", r.notes);
    }
    assert_eq!(installed(&lib), ["v0.7.3", "v0.7.4"]);
}

/// The package that was fetched is used again: a second folder of the same release costs no traffic. A package that is
/// not the official one is refused before anything is fetched, and is left on disk.
#[test]
fn a_package_on_disk_is_reused_and_a_wrong_one_is_refused_and_left_alone() {
    let (t, lib, fake) = setup();
    let ad = BasaltAdapter::new(lib.clone());
    let u = fake.updater(&lib);
    let (name, bytes) = release_zip("v0.7.3");
    fake.publish(BASALT, "v0.7.3", vec![(name.clone(), bytes.clone())]);
    let first = unpack(&bytes, &t.path().join("first"));
    let offer = ad.official_offer(&u, &first, Some("v0.7.3"), None).unwrap();
    ad.verify_official_folder(&u, &offer, &NoProgress).unwrap();
    let fetched = fake.dl_hits();
    assert!(fetched >= 1);
    // a second folder of the same release: the package is already in the library's downloads folder
    let second = unpack(&bytes, &t.path().join("second"));
    let again = ad.official_offer(&u, &second, Some("v0.7.3"), None).unwrap();
    assert!(again.package_ready(), "the package on disk is the trusted one");
    assert_eq!(again.download_bytes(), 0, "nothing has to be fetched again");
    let verified = ad.verify_official_folder(&u, &again, &NoProgress).unwrap();
    assert_eq!(fake.dl_hits(), fetched, "the reused package was not fetched again");
    assert_eq!(ad.import_official_folder(&verified, &NoProgress).unwrap().build.build.version, "v0.7.3");
    // a package the person points at that is not the official one
    let wrong = t.path().join("wrong.zip");
    let (_, other) = release_zip("v0.7.4");
    std::fs::write(&wrong, &other).unwrap();
    let e = ad.official_offer(&u, &first, Some("v0.7.3"), Some(&wrong)).unwrap_err();
    assert_eq!(plinth_core::msg::HasCode::coded(&e).code, plinth_core::msg::Code::BasaltOfficialPackageMismatch, "{e}");
    assert!(wrong.is_file(), "a package the person pointed at is never thrown away");
    assert_eq!(fake.dl_hits(), fetched, "nothing was fetched for a wrong package");
}

/// A folder that is not the package — a changed file, a file the package does not have, a missing file — is refused as a
/// whole, and nothing is imported.
#[test]
fn a_tampered_folder_is_refused_and_nothing_is_imported() {
    let (t, lib, fake) = setup();
    let ad = BasaltAdapter::new(lib.clone());
    let u = fake.updater(&lib);
    let (name, bytes) = release_zip("v0.7.3");
    fake.publish(BASALT, "v0.7.3", vec![(name, bytes.clone())]);
    let case = |what: &str, change: &dyn Fn(&Path)| {
        let folder = unpack(&bytes, &t.path().join(what));
        change(&folder);
        let offer = ad.official_offer(&u, &folder, Some("v0.7.3"), None).unwrap();
        let e = ad.verify_official_folder(&u, &offer, &NoProgress).unwrap_err();
        assert_eq!(plinth_core::msg::HasCode::coded(&e).code, plinth_core::msg::Code::BasaltOfficialFolderDiffers, "{what}: {e}");
    };
    case("changed", &|f| std::fs::write(f.join("tools/model_file.py"), b"VERSION = 3\n").unwrap());
    case("extra", &|f| std::fs::write(f.join("bin/cudart64_13.dll"), b"dll").unwrap());
    case("missing", &|f| std::fs::remove_file(f.join("LICENSE")).unwrap());
    assert!(installed(&lib).is_empty(), "nothing was imported");
}

/// No network: the operation says so with its own code, and nothing is fetched and nothing is imported.
#[test]
fn without_a_network_nothing_is_fetched_and_nothing_is_imported() {
    let (t, lib, fake) = setup();
    let ad = BasaltAdapter::new(lib.clone());
    let u = fake.offline_updater(&lib);
    let (name, bytes) = release_zip("v0.7.3");
    fake.publish(BASALT, "v0.7.3", vec![(name, bytes.clone())]);
    let folder = unpack(&bytes, &t.path().join("basalt-v0.7.3-windows-x64"));
    let e = ad.official_offer(&u, &folder, Some("v0.7.3"), None).unwrap_err();
    assert_eq!(plinth_core::msg::HasCode::coded(&e).code, plinth_core::msg::Code::BasaltOfficialNoSource, "{e}");
    assert_eq!(fake.dl_hits(), 0);
    assert!(installed(&lib).is_empty());
    // and the scan still lists the folder, offline, with its reason
    let ad = BasaltAdapter::new(lib.clone()).with_scan_dir(t.path(), "a folder you added");
    let (found, rejected) = ad.discover_with_rejected();
    assert!(found.is_empty());
    assert!(rejected.iter().any(|r| r.root == folder), "{rejected:?}");
}

/// A cancel leaves nothing behind: no package that looks finished, no build in the library.
#[test]
fn a_cancelled_verification_leaves_no_package_and_no_build() {
    struct Stop;
    impl Progress for Stop {
        fn event(&self, _: ProgressEvent) {}
        fn cancelled(&self) -> bool {
            true
        }
    }
    let (t, lib, fake) = setup();
    let ad = BasaltAdapter::new(lib.clone());
    let u = fake.updater(&lib);
    let (name, bytes) = release_zip("v0.7.3");
    fake.publish(BASALT, "v0.7.3", vec![(name, bytes.clone())]);
    let folder = unpack(&bytes, &t.path().join("basalt-v0.7.3-windows-x64"));
    let offer = ad.official_offer(&u, &folder, Some("v0.7.3"), None).unwrap();
    let e = ad.verify_official_folder(&u, &offer, &Stop).unwrap_err();
    assert!(matches!(e, plinth_engines::Error::Cancelled), "{e}");
    assert_eq!(fake.dl_hits(), 0, "a cancelled operation fetches nothing");
    assert!(!offer.package_path().exists(), "no package that looks finished is left");
    assert!(installed(&lib).is_empty());
}

/// A package whose bytes are not the published ones is refused and thrown away; the folder is not imported.
#[test]
fn a_package_that_is_not_the_published_one_is_thrown_away() {
    let (t, lib, fake) = setup();
    let ad = BasaltAdapter::new(lib.clone());
    let u = fake.updater(&lib);
    let (name, bytes) = release_zip("v0.7.3");
    fake.publish(BASALT, "v0.7.3", vec![(name, bytes.clone())]);
    fake.st.lock().unwrap().corrupt = true;
    let folder = unpack(&bytes, &t.path().join("basalt-v0.7.3-windows-x64"));
    let offer = ad.official_offer(&u, &folder, Some("v0.7.3"), None).unwrap();
    let e = ad.verify_official_folder(&u, &offer, &NoProgress).unwrap_err();
    let code = plinth_core::msg::HasCode::coded(&e).code;
    assert!(matches!(code, plinth_core::msg::Code::EngineHashMismatch | plinth_core::msg::Code::EngineDownloadFailed), "{code:?}: {e}");
    assert!(!offer.package_path().exists(), "the damaged package was thrown away");
    assert!(installed(&lib).is_empty());
}
