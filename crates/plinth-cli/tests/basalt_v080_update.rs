//! `plinth engine update basalt` and the public `plinth engine import --verify-official` recovery path against a local
//! cached GitHub answer and a local HTTP asset server: nothing leaves the machine.
//!
//! Windows only: the official release layout and the Basalt launcher use `bin/basalt.exe` and `.venv\Scripts`.

#![cfg(windows)]

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

fn sha(b: &[u8]) -> String {
    plinth_core::hash::sha256_bytes(b)
}

fn python() -> Option<PathBuf> {
    let candidates = std::env::var("PLINTH_TEST_PYTHON").ok().into_iter().chain(["python".to_string(), "python3".to_string(), "py".to_string()]);
    plinth_runtime::dialogs::no_system_error_dialogs();
    candidates
        .into_iter()
        .find(|c| Command::new(c).arg("--version").output().is_ok_and(|o| o.status.success()))
        .map(PathBuf::from)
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

fn unpack(bytes: &[u8], into: &Path) -> PathBuf {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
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

const BASIC_EXE: &[u8] = b"not a windows executable (fixture)";
const PYPROJECT: &[u8] = b"[project]\nname = \"basalt\"\nrequires-python = \">=3.12\"\n";

/// The project dependency pins of official v0.8.0 `uv.lock` (only the entries the server checks).
fn lock_text() -> String {
    let deps = [("jinja2", "3.1.6"), ("markupsafe", "3.0.3"), ("numpy", "2.5.3"), ("pillow", "12.3.0"), ("pypdf", "7.0.1"), ("psutil", "7.2.2"), ("pyyaml", "6.0.3"), ("regex", "2026.9.10"), ("tqdm", "4.70.1")];
    let names = deps.iter().map(|(n, _)| format!("{{ name = \"{n}\" }}")).collect::<Vec<_>>().join(", ");
    let mut s = format!("version = 1\n\n[[package]]\nname = \"basalt\"\nversion = \"0\"\nsource = {{ virtual = \".\" }}\ndependencies = [{names}]\n");
    for (n, v) in deps {
        s.push_str(&format!("\n[[package]]\nname = \"{n}\"\nversion = \"{v}\"\n"));
    }
    s
}

fn basalt_package() -> (String, Vec<u8>) {
    let top = "basalt-v0.8.0-windows-x64";
    let f = |n: &str| format!("{top}/{n}");
    (
        format!("{top}.zip"),
        zip_of(&[
            (&f("bin/basalt.exe"), BASIC_EXE.to_vec()),
            (&f("serve/__init__.py"), b"".to_vec()),
            (&f("tools/model_file.py"), b"VERSION = 2\n".to_vec()),
            (&f("data/profiles/qwen4exp-40x256.prof"), b"profile".to_vec()),
            (&f("LICENSE"), b"licence".to_vec()),
            (&f("uv.lock"), lock_text().into_bytes()),
            (&f("pyproject.toml"), PYPROJECT.to_vec()),
        ]),
    )
}

fn converter_package() -> (String, Vec<u8>) {
    let top = "basalt-v0.8.0";
    let mut files: Vec<(String, Vec<u8>)> = plinth_engines::basalt::CONVERTER_FILES
        .iter()
        .map(|f| (format!("{top}/tools/convert/{f}"), format!("# {f}\n").into_bytes()))
        .collect();
    files.push((format!("{top}/data/draft-vocab/qwen4-mtp.txt"), b"0\n1\n".to_vec()));
    let refs: Vec<(&str, Vec<u8>)> = files.iter().map(|(n, b)| (n.as_str(), b.clone())).collect();
    ("basalt-v0.8.0-source.zip".to_string(), zip_of(&refs))
}

struct Server {
    base: String,
    files: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    hits: Arc<Mutex<usize>>,
}

impl Server {
    fn hits(&self) -> usize {
        *self.hits.lock().unwrap()
    }
}

fn start_server() -> Server {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let files: Arc<Mutex<HashMap<String, Vec<u8>>>> = Arc::new(Mutex::new(HashMap::new()));
    let hits: Arc<Mutex<usize>> = Arc::new(Mutex::new(0));
    let files2 = files.clone();
    let hits2 = hits.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { return };
            let files = files2.clone();
            let hits = hits2.clone();
            std::thread::spawn(move || {
                *hits.lock().unwrap() += 1;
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
                        range = v.trim().strip_prefix("bytes=").and_then(|v| v.split_once('-')).and_then(|(a, b)| Some((a.parse::<usize>().ok()?, b.parse::<usize>().ok())));
                    }
                }
                let path = first.split_whitespace().nth(1).unwrap_or("/").to_string();
                let name = path.rsplit('/').next().unwrap_or_default().to_string();
                let body = files.lock().unwrap().get(&name).cloned();
                let Some(body) = body else {
                    let _ = write!(s, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    return;
                };
                if let Some((start, end)) = range.filter(|_| !body.is_empty()) {
                    let end = end.unwrap_or(body.len() - 1).min(body.len() - 1);
                    if start <= end {
                        let _ = write!(
                            s,
                            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len(),
                            end + 1 - start
                        );
                        let _ = s.write_all(&body[start..=end]);
                        return;
                    }
                }
                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = s.write_all(&body);
            });
        }
    });
    Server { base, files, hits }
}

/// A cached `/releases/latest` and `/releases/tags/v0.8.0` answer attributed to api.github.com (the same shape the
/// updater writes after a real official API response), so no network lookup is needed.
fn cache_release(lib: &Path, base: &str, engine: (&str, &[u8]), converter: (&str, &[u8])) {
    let asset = |name: &str, bytes: &[u8]| {
        serde_json::json!({
            "name": name, "size": bytes.len(), "digest": format!("sha256:{}", sha(bytes)),
            "browser_download_url": format!("{base}/dl/{name}"),
        })
    };
    let body = serde_json::json!({
        "tag_name": "v0.8.0", "name": "Basalt 0.8.0",
        "html_url": "https://github.com/jesdga95/basalt/releases/tag/v0.8.0",
        "published_at": "2026-12-15T17:17:53Z", "prerelease": false, "body": "notes",
        "assets": [asset(engine.0, engine.1), asset(converter.0, converter.1)],
    })
    .to_string();
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let dir = lib.join("cache").join("updates");
    std::fs::create_dir_all(&dir).unwrap();
    for path in ["/repos/jesdga95/basalt/releases/latest", "/repos/jesdga95/basalt/releases/tags/v0.8.0"] {
        let h = sha(path.as_bytes());
        let entry = serde_json::json!({ "path": path, "etag": null, "via": "https://api.github.com", "fetched_at": now, "body": body });
        std::fs::write(dir.join(format!("{}.json", &h[..20])), serde_json::to_vec(&entry).unwrap()).unwrap();
    }
}

struct Out {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Out {
    fn json(&self) -> Value {
        serde_json::from_str(self.stdout.trim()).unwrap_or_else(|e| panic!("stdout is not one JSON object ({e}): {:?}\nstderr: {}", self.stdout, self.stderr))
    }

    /// `engine import --verify-official --json` prints the offer and then the import result, one JSON object each.
    fn last_json(&self) -> Value {
        let mut last = None;
        for v in serde_json::Deserializer::from_str(self.stdout.trim()).into_iter::<Value>() {
            last = Some(v.unwrap_or_else(|e| panic!("stdout is not JSON lines ({e}): {:?}\nstderr: {}", self.stdout, self.stderr)));
        }
        last.unwrap_or_else(|| panic!("stdout has no JSON ({:?})", self.stdout))
    }
}

fn run(root: &Path, args: &[&str]) -> Out {
    let mut c = Command::new(env!("CARGO_BIN_EXE_plinth"));
    c.args(args);
    for k in ["PLINTH_JSON", "PLINTH_LIBRARY", "PLINTH_ENGINE_SCAN", "PLINTH_SETTINGS", "PLINTH_MANAGEMENT_KEY", "GITHUB_TOKEN", "GH_TOKEN", "PLINTH_NO_MIRROR"] {
        c.env_remove(k);
    }
    c.env("PLINTH_DATA_DIR", root.join("data"));
    c.env("PLINTH_LOCK_DIR", root.join("locks"));
    c.env("APPDATA", root.join("appdata"));
    c.env("LOCALAPPDATA", root.join("localappdata"));
    let o = c.stdin(Stdio::null()).output().expect("start plinth");
    Out { code: o.status.code().unwrap_or(-1), stdout: String::from_utf8_lossy(&o.stdout).into_owned(), stderr: String::from_utf8_lossy(&o.stderr).into_owned() }
}

fn venv(py: &Path, dir: &Path) -> Option<PathBuf> {
    plinth_runtime::dialogs::no_system_error_dialogs();
    let ok = Command::new(py).args(["-m", "venv", "--without-pip"]).arg(dir).output().is_ok_and(|o| o.status.success());
    ok.then(|| dir.join("Scripts").join("python.exe")).filter(|p| p.is_file())
}

/// Every directory under `engines/basalt`, including dot-prefixed staging folders.
fn engine_folders(lib: &Path) -> Vec<String> {
    let dir = lib.join("engines").join("basalt");
    let mut v: Vec<String> = std::fs::read_dir(dir).into_iter().flatten().flatten().filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false)).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    v.sort();
    v
}

/// From the public CLI: an in-app update to v0.8.0 with the carried bare Python fails, says the in-app update is blocked
/// (its staging folder is gone), leaves the old build active and unchanged, and points at official import as the usable
/// next step; that import succeeds through the public CLI and keeps `uv.lock` + `pyproject.toml` in the imported build
/// folder, where the user's `uv sync --locked` can create the matching `.venv`.
#[test]
fn cli_update_blocks_on_locked_python_and_official_import_keeps_the_repair_files() {
    let Some(py) = python() else {
        eprintln!("no Python here: the Basalt v0.8.0 CLI update/import test is skipped");
        return;
    };
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let lib = root.join("lib");
    let data = root.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let Some(py_path) = venv(&py, &root.join("bare-venv")) else {
        eprintln!("python -m venv is not available: the Basalt v0.8.0 CLI update/import test is skipped");
        return;
    };
    // The installed v0.6.2 build whose recorded Python is the bare venv (the Strata-control shape that lacks the nine packages).
    let old = lib.join("engines").join("basalt").join("v0.6.2-cuda13");
    std::fs::create_dir_all(old.join("src/bin")).unwrap();
    std::fs::create_dir_all(old.join("src/tools")).unwrap();
    std::fs::create_dir_all(old.join("runtime")).unwrap();
    std::fs::create_dir_all(old.join("converter")).unwrap();
    std::fs::write(old.join("src/bin/basalt.exe"), BASIC_EXE).unwrap();
    std::fs::write(old.join("src/bin/version.txt"), b"v0.6.2").unwrap();
    std::fs::write(old.join("src/tools/model_file.py"), b"VERSION = 2\n").unwrap();
    std::fs::write(old.join("runtime/cudart64_13.dll"), b"cuda").unwrap();
    std::fs::write(old.join("converter/convert.py"), b"# converter").unwrap();
    std::fs::write(
        old.join("engine.json"),
        serde_json::json!({
            "engine": "basalt", "version": "v0.6.2", "backend": "cuda13", "commit": null, "mode": "downloaded",
            "server_exe": "src/bin/basalt.exe", "bin_dir": "src/bin",
            "components": { "runtime_dir": "root:runtime", "converter_dir": "root:converter", "python": py_path.to_string_lossy() },
            "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z"
        })
        .to_string(),
    )
    .unwrap();

    let (engine_name, engine_bytes) = basalt_package();
    let (conv_name, conv_bytes) = converter_package();
    let server = start_server();
    server.files.lock().unwrap().insert(engine_name.clone(), engine_bytes.clone());
    server.files.lock().unwrap().insert(conv_name.clone(), conv_bytes.clone());
    // A local mirror carries the official GitHub asset URLs for this test: no real network is reached.
    std::fs::write(data.join("settings.json"), serde_json::json!({ "github_mirrors": [server.base.clone()], "proxy": null }).to_string()).unwrap();
    cache_release(&lib, &server.base, (&engine_name, &engine_bytes), (&conv_name, &conv_bytes));

    let out = run(root, &["engine", "update", "basalt", "--library", &lib.to_string_lossy(), "--json"]);
    assert_eq!(out.code, 6, "a failed update exits 6; stdout={:?} stderr={:?}", out.stdout, out.stderr);
    let rep = out.json();
    assert_eq!(rep["outcome"], "failed", "{rep}");
    let msg = rep["message"].as_str().unwrap_or_default();
    assert!(msg.contains("in-app update") && msg.contains("staging folder") && msg.contains("verify-official") && msg.contains("uv sync --locked"), "{msg}");
    assert!(msg.contains("downloads folder") && msg.contains("--yes"), "{msg}");
    assert!(msg.contains("lacks jinja2") && msg.contains("pypdf"), "{msg}");
    assert!(msg.contains("still active and unchanged"), "{msg}");
    assert_eq!(engine_folders(&lib), ["v0.6.2-cuda13"], "no staging folder or half-made build remains");
    let cached = lib.join("downloads").join(&engine_name);
    assert!(cached.is_file(), "the failed update keeps its verified package: {}", cached.display());

    // The usable next step in the message, through the public CLI with no `--package`: it imports from the verified ZIP
    // the failed update left in the library downloads folder, without downloading again.
    let folder = unpack(&engine_bytes, &root.join("basalt-v0.8.0-windows-x64"));
    let downloads_before = server.hits();
    let out = run(
        root,
        &[
            "engine", "import", "--engine", "basalt", "--verify-official", &folder.to_string_lossy(),
            "--release", "v0.8.0", "--library", &lib.to_string_lossy(), "--json",
        ],
    );
    assert_eq!(out.code, 0, "the printed cached-ZIP import succeeds; stdout={:?} stderr={:?}", out.stdout, out.stderr);
    assert_eq!(server.hits(), downloads_before, "the cached ZIP was reused, not fetched again");
    let imported = out.last_json();
    let build_root = PathBuf::from(imported["imported"]["root"].as_str().expect("the imported build root"));
    assert_eq!(imported["imported"]["version"], "v0.8.0", "{imported}");
    assert_eq!(std::fs::read_to_string(build_root.join("uv.lock")).unwrap(), lock_text());
    assert_eq!(std::fs::read(build_root.join("pyproject.toml")).unwrap(), PYPROJECT);
    assert!(engine_folders(&lib).iter().any(|n| n == "v0.8.0-cuda13"), "the imported build is in the library: {:?}", engine_folders(&lib));

    // If the cached ZIP is gone, the same command without `--yes` imports nothing and says what to do; adding `--yes`
    // fetches the verified package and imports it.
    std::fs::remove_file(&cached).unwrap();
    let hits = server.hits();
    let out = run(
        root,
        &[
            "engine", "import", "--engine", "basalt", "--verify-official", &folder.to_string_lossy(),
            "--release", "v0.8.0", "--library", &lib.to_string_lossy(), "--json",
        ],
    );
    assert_eq!(out.code, 2, "without a cached ZIP and without --yes the import stops at the offer; stdout={:?} stderr={:?}", out.stdout, out.stderr);
    let offer = out.last_json();
    assert_eq!(offer["package_ready"], false, "{offer}");
    assert_eq!(offer["confirmed"], false, "{offer}");
    assert_eq!(server.hits(), hits, "nothing was downloaded without --yes");
    let out = run(
        root,
        &[
            "engine", "import", "--engine", "basalt", "--verify-official", &folder.to_string_lossy(),
            "--release", "v0.8.0", "--library", &lib.to_string_lossy(), "--yes", "--json",
        ],
    );
    assert_eq!(out.code, 0, "with --yes the missing ZIP is fetched and imported; stdout={:?} stderr={:?}", out.stdout, out.stderr);
    assert!(server.hits() > hits, "--yes fetched the verified package");
    assert_eq!(out.last_json()["imported"]["version"], "v0.8.0");
}
