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
    basalt_package_with_exe(BASIC_EXE)
}

fn basalt_package_with_exe(exe: &[u8]) -> (String, Vec<u8>) {
    let top = "basalt-v0.8.0-windows-x64";
    let f = |n: &str| format!("{top}/{n}");
    (
        format!("{top}.zip"),
        zip_of(&[
            (&f("bin/basalt.exe"), exe.to_vec()),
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

/// The converter source whose `convert.py --help` prints the flags the start-up test looks for.
fn converter_package_working() -> (String, Vec<u8>) {
    let top = "basalt-v0.8.0";
    let mut files: Vec<(String, Vec<u8>)> = plinth_engines::basalt::CONVERTER_FILES
        .iter()
        .map(|f| {
            let body = if *f == "convert.py" { "print('--gguf --out --no-vision --compat-bf16 --mmproj --verify')\n".to_string() } else { format!("# {f}\n") };
            (format!("{top}/tools/convert/{f}"), body.into_bytes())
        })
        .collect();
    files.push((format!("{top}/data/draft-vocab/qwen4-mtp.txt"), b"0\n1\n".to_vec()));
    let refs: Vec<(&str, Vec<u8>)> = files.iter().map(|(n, b)| (n.as_str(), b.clone())).collect();
    ("basalt-v0.8.0-source.zip".to_string(), zip_of(&refs))
}

const DEPS: [(&str, &str); 9] = [
    ("jinja2", "3.1.6"),
    ("markupsafe", "3.0.3"),
    ("numpy", "2.5.3"),
    ("pillow", "12.3.0"),
    ("pypdf", "7.0.1"),
    ("psutil", "7.2.2"),
    ("pyyaml", "6.0.3"),
    ("regex", "2026.9.10"),
    ("tqdm", "4.70.1"),
];

fn install_packages(site: &Path) {
    std::fs::create_dir_all(site).unwrap();
    for (name, version) in DEPS {
        let d = site.join(format!("{name}-{version}.dist-info"));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("METADATA"), format!("Metadata-Version: 2.1\nName: {name}\nVersion: {version}\n")).unwrap();
    }
}

/// The stand-in executable built by `cargo build -p plinth-engines --example fake_engine`.
fn fake_engine() -> Vec<u8> {
    let me = std::env::current_exe().unwrap();
    for a in me.ancestors().skip(1) {
        for name in ["fake_engine.exe", "fake_engine"] {
            let p = a.join("examples").join(name);
            if p.is_file() {
                return std::fs::read(p).unwrap();
            }
        }
    }
    panic!("fake_engine was not found above {}: run `cargo build -p plinth-engines --example fake_engine` first", me.display());
}

/// A snapshot of a folder's files and directories (relative path, kind, size, SHA-256), to show a failure
/// or a test did not change the shared Python or a user's source folder.
fn snapshot_tree(dir: &Path) -> Vec<(String, &'static str, u64, String)> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, &'static str, u64, String)>) {
        let mut entries: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let p = e.path();
            let rel = p.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
            if p.is_dir() {
                out.push((rel, "dir", 0, String::new()));
                walk(base, &p, out);
            } else if p.is_file() {
                let bytes = std::fs::read(&p).unwrap();
                out.push((rel, "file", bytes.len() as u64, sha(&bytes)));
            }
        }
    }
    let mut out = Vec::new();
    if dir.is_dir() {
        walk(dir, dir, &mut out);
    }
    out
}

/// A v0.6.2 downloaded/legacy build carrying the given Python, laid out the way the update reads it.
fn write_old_build(lib: &Path, exe: &[u8], python: &Path) {
    let old = lib.join("engines").join("basalt").join("v0.6.2-cuda13");
    std::fs::create_dir_all(old.join("src/bin")).unwrap();
    std::fs::create_dir_all(old.join("src/tools")).unwrap();
    std::fs::create_dir_all(old.join("runtime")).unwrap();
    std::fs::create_dir_all(old.join("converter")).unwrap();
    std::fs::write(old.join("src/bin/basalt.exe"), exe).unwrap();
    std::fs::write(old.join("src/bin/version.txt"), b"v0.6.2").unwrap();
    std::fs::write(old.join("src/tools/model_file.py"), b"VERSION = 2\n").unwrap();
    std::fs::write(old.join("runtime/cudart64_13.dll"), b"cuda").unwrap();
    std::fs::write(old.join("converter/convert.py"), b"# converter").unwrap();
    std::fs::write(
        old.join("engine.json"),
        serde_json::json!({
            "engine": "basalt", "version": "v0.6.2", "backend": "cuda13", "commit": null, "mode": "downloaded",
            "server_exe": "src/bin/basalt.exe", "bin_dir": "src/bin",
            "components": { "runtime_dir": "root:runtime", "converter_dir": "root:converter", "python": python.to_string_lossy() },
            "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z"
        })
        .to_string(),
    )
    .unwrap();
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
    run_in(None, root, args)
}

fn run_in(cwd: Option<&Path>, root: &Path, args: &[&str]) -> Out {
    let mut c = Command::new(env!("CARGO_BIN_EXE_plinth"));
    if let Some(d) = cwd {
        c.current_dir(d);
    }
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

/// A self-built temporary folder on a volume other than the one `near` is on (Windows only: the tests use another
/// drive letter so `import_build` fails its hard link and takes the real cross-volume referenced route).
fn other_volume_tempdir(near: &Path) -> Option<tempfile::TempDir> {
    let near_s = near.to_string_lossy().to_ascii_uppercase();
    let near_letter = near_s.chars().next()?;
    for letter in ['D', 'E', 'F', 'G', 'H', 'I', 'J', 'K', 'L', 'M', 'N', 'O', 'P', 'Q', 'R', 'S', 'T', 'U', 'V', 'W', 'X', 'Y', 'Z'] {
        if letter == near_letter {
            continue;
        }
        let root = PathBuf::from(format!("{letter}:\\"));
        if !root.is_dir() {
            continue;
        }
        if let Ok(dir) = tempfile::Builder::new().prefix("plinth-462-cross-").tempdir_in(&root) {
            return Some(dir);
        }
    }
    None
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
    assert!(msg.contains("real project folder") && msg.contains("source folder"), "the update recovery points at the import result's real folder, including a cross-volume source folder: {msg}");
    assert!(!msg.contains("in the imported build folder"), "the old unconditional imported-build-folder wording is gone: {msg}");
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

fn active_name(lib: &Path) -> String {
    let v: Value = serde_json::from_slice(&std::fs::read(lib.join("engines").join("basalt").join("active.json")).unwrap()).unwrap();
    v["active"].as_str().unwrap().to_string()
}

/// A healthy carried Python and a relative `--library` from the calling directory: the update resolves the
/// library from where the command was started and switches, then rollback goes back.
#[test]
fn cli_update_with_relative_library_from_cwd_updates_a_healthy_environment_and_rolls_back() {
    let Some(py) = python() else {
        eprintln!("no Python here: the relative --library CLI test is skipped");
        return;
    };
    let exe = fake_engine();
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let lib = root.join("lib dir");
    std::fs::create_dir_all(root.join("data")).unwrap();
    let Some(py_path) = venv(&py, &root.join("healthy-venv")) else {
        eprintln!("python -m venv is not available: the relative --library CLI test is skipped");
        return;
    };
    install_packages(&root.join("healthy-venv").join("Lib").join("site-packages"));
    write_old_build(&lib, &exe, &py_path);
    let (engine_name, engine_bytes) = basalt_package_with_exe(&exe);
    let (conv_name, conv_bytes) = converter_package_working();
    let server = start_server();
    server.files.lock().unwrap().insert(engine_name.clone(), engine_bytes.clone());
    server.files.lock().unwrap().insert(conv_name.clone(), conv_bytes.clone());
    std::fs::write(root.join("data").join("settings.json"), serde_json::json!({ "github_mirrors": [server.base.clone()], "proxy": null }).to_string()).unwrap();
    cache_release(&lib, &server.base, (&engine_name, &engine_bytes), (&conv_name, &conv_bytes));

    let out = run_in(Some(root), root, &["engine", "update", "basalt", "--library", "lib dir", "--json"]);
    assert_eq!(out.code, 0, "a relative --library with a healthy environment must update; stdout={:?} stderr={:?}", out.stdout, out.stderr);
    let rep = out.json();
    assert_eq!(rep["outcome"], "updated", "{rep}");
    let used = PathBuf::from(rep["library_used"]["path"].as_str().expect("library_used path"));
    assert!(used.is_absolute(), "the relative --library resolves to an absolute path: {used:?}");
    assert_eq!(std::fs::canonicalize(&used).unwrap(), std::fs::canonicalize(&lib).unwrap());
    assert_eq!(engine_folders(&lib), ["v0.6.2-cuda13", "v0.8.0-cuda13"]);
    assert_eq!(active_name(&lib), "v0.8.0-cuda13");

    let out = run_in(Some(root), root, &["engine", "rollback", "basalt", "--library", "lib dir", "--json"]);
    assert_eq!(out.code, 0, "rollback with the same relative library succeeds; stdout={:?} stderr={:?}", out.stdout, out.stderr);
    assert_eq!(out.json()["to"], "v0.6.2", "{}", out.stdout);
    assert_eq!(active_name(&lib), "v0.6.2-cuda13");
}

/// From the public CLI: the failed update keeps the old build and shared Python unchanged, prepares a safe
/// isolated environment folder (not inside the build), the repaired environment lets the update switch with an
/// intact manifest, rollback returns to the old build, and tampering with the downloaded build is refused while
/// its existing `.venv` is never deleted automatically.
#[test]
fn cli_failed_update_repair_rollback_and_tamper_rejection() {
    let Some(py) = python() else {
        eprintln!("no Python here: the Basalt v0.8.0 repair/rollback CLI test is skipped");
        return;
    };
    let exe = fake_engine();
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let lib = root.join("my lib");
    std::fs::create_dir_all(root.join("data")).unwrap();
    let Some(bare_py) = venv(&py, &root.join("bare-venv")) else {
        eprintln!("python -m venv is not available: the Basalt v0.8.0 repair/rollback CLI test is skipped");
        return;
    };
    write_old_build(&lib, &exe, &bare_py);
    let (engine_name, engine_bytes) = basalt_package_with_exe(&exe);
    let (conv_name, conv_bytes) = converter_package_working();
    let server = start_server();
    server.files.lock().unwrap().insert(engine_name.clone(), engine_bytes.clone());
    server.files.lock().unwrap().insert(conv_name.clone(), conv_bytes.clone());
    std::fs::write(root.join("data").join("settings.json"), serde_json::json!({ "github_mirrors": [server.base.clone()], "proxy": null }).to_string()).unwrap();
    cache_release(&lib, &server.base, (&engine_name, &engine_bytes), (&conv_name, &conv_bytes));
    let shared_before = snapshot_tree(&root.join("bare-venv"));
    let lib_s = lib.to_string_lossy().into_owned();
    let quoted_lib = format!("\"{lib_s}\"");

    let out = run(root, &["engine", "update", "basalt", "--library", &lib_s, "--json"]);
    assert_eq!(out.code, 6, "a failed update exits 6; stdout={:?} stderr={:?}", out.stdout, out.stderr);
    let rep = out.json();
    assert_eq!(rep["outcome"], "failed", "{rep}");
    let msg = rep["message"].as_str().unwrap_or_default();
    let recovery = lib.join("venvs").join("basalt").join("v0.8.0-cuda13");
    assert!(msg.contains("in-app update") && msg.contains("staging folder") && msg.contains("verify-official") && msg.contains("uv sync --locked"), "{msg}");
    assert!(msg.contains("downloads folder") && msg.contains("--yes"), "{msg}");
    assert!(msg.contains("lacks jinja2") && msg.contains("pypdf"), "{msg}");
    assert!(msg.contains("still active and unchanged"), "{msg}");
    assert!(msg.contains(&format!("--library {quoted_lib}")), "the recovery command keeps the selected library quoted: {msg}");
    assert!(msg.contains(&recovery.to_string_lossy().to_string()), "the recovery message names the isolated environment folder: {msg}");
    assert_eq!(engine_folders(&lib), ["v0.6.2-cuda13"], "no staging folder or half-made build remains");
    assert_eq!(snapshot_tree(&root.join("bare-venv")), shared_before, "the shared Python is unchanged by the failure");
    assert!(lib.join("downloads").join(&engine_name).is_file(), "the failed update keeps its verified package");
    assert_eq!(std::fs::read_to_string(recovery.join("uv.lock")).unwrap(), lock_text());
    assert_eq!(std::fs::read(recovery.join("pyproject.toml")).unwrap(), PYPROJECT);
    assert!(!lib.join("engines").join("basalt").join("v0.8.0-cuda13").exists());

    // The user builds their environment in the isolated folder. A failed retry while packages are still missing
    // preserves that environment and every file already in it.
    let marker = recovery.join("existing-env.txt");
    std::fs::write(&marker, b"keep my environment").unwrap();
    let Some(recovery_py) = venv(&py, &recovery.join(".venv")) else {
        eprintln!("python -m venv is not available: the isolated recovery setup is skipped");
        return;
    };
    let recovery_snapshot = snapshot_tree(&recovery);
    let out = run(root, &["engine", "update", "basalt", "--library", &lib_s, "--json"]);
    assert_eq!(out.code, 6, "still failing while the isolated environment lacks packages; stdout={:?} stderr={:?}", out.stdout, out.stderr);
    assert!(marker.is_file() && recovery_py.is_file(), "the existing environment is not deleted when the retry fails");
    assert_eq!(snapshot_tree(&recovery), recovery_snapshot, "the failed retry changes nothing in the existing isolated environment");
    assert_eq!(snapshot_tree(&root.join("bare-venv")), shared_before, "the shared Python is unchanged by the failed retry");
    assert_eq!(engine_folders(&lib), ["v0.6.2-cuda13"]);

    // Repair the isolated environment the way the message says (uv sync --locked installs the nine pinned packages).
    install_packages(&recovery.join(".venv").join("Lib").join("site-packages"));
    let out = run(root, &["engine", "update", "basalt", "--library", &lib_s, "--json"]);
    assert_eq!(out.code, 0, "the update switches once the isolated environment is repaired; stdout={:?} stderr={:?}", out.stdout, out.stderr);
    let rep = out.json();
    assert_eq!(rep["outcome"], "updated", "{rep}");
    assert_eq!(engine_folders(&lib), ["v0.6.2-cuda13", "v0.8.0-cuda13"]);
    assert_eq!(active_name(&lib), "v0.8.0-cuda13");
    let new_root = lib.join("engines").join("basalt").join("v0.8.0-cuda13");
    assert!(plinth_engines::build_manifest::verify(&new_root).is_ok(), "the downloaded build's manifest still verifies");
    assert!(!new_root.join(".venv").exists(), "the downloaded build folder has no .venv added");
    assert!(new_root.join("uv.lock").is_file() && new_root.join("pyproject.toml").is_file());
    assert!(marker.is_file(), "the user's isolated environment stays after the switch");
    assert_eq!(snapshot_tree(&root.join("bare-venv")), shared_before, "the shared Python is unchanged after the update");

    // Rollback to the old build works, and the repaired downloaded build stayed a valid earlier build.
    let out = run(root, &["engine", "rollback", "basalt", "--library", &lib_s, "--json"]);
    assert_eq!(out.code, 0, "rollback to the old build succeeds; stdout={:?} stderr={:?}", out.stdout, out.stderr);
    assert_eq!(out.json()["to"], "v0.6.2", "{}", out.stdout);
    assert_eq!(active_name(&lib), "v0.6.2-cuda13");

    // Rollback back to the repaired downloaded build: its manifest still verifies and its isolated environment
    // still satisfies uv.lock, so moving onto a later build and going back to it works.
    let later = lib.join("engines").join("basalt").join("v0.8.1-cuda13");
    std::fs::create_dir_all(later.join("bin")).unwrap();
    std::fs::write(later.join("bin").join("basalt.exe"), &exe).unwrap();
    std::fs::write(later.join("bin").join("version.txt"), b"v0.8.1").unwrap();
    std::fs::write(
        later.join("engine.json"),
        serde_json::json!({
            "engine": "basalt", "version": "v0.8.1", "backend": "cuda13", "commit": null, "mode": "downloaded",
            "server_exe": "bin/basalt.exe", "bin_dir": "bin", "components": {},
            "imported_from": null, "created_at": "2026-12-17T00:00:00.000Z", "manifest": true
        })
        .to_string(),
    )
    .unwrap();
    plinth_engines::build_manifest::write(
        &later,
        plinth_engines::EngineId::Basalt,
        "v0.8.1",
        plinth_engines::build_manifest::Upstream::new(
            "jesdga95/basalt",
            "v0.8.1",
            vec![],
            plinth_engines::update::ChecksumTrust::GithubOfficial,
        ),
    )
    .unwrap();
    plinth_engines::active::write(
        &plinth_engines::Library::new(lib.clone()),
        plinth_engines::EngineId::Basalt,
        "v0.8.1-cuda13",
        Some("v0.8.0-cuda13"),
        "test later build",
    )
    .unwrap();
    let out = run(root, &["engine", "rollback", "basalt", "--library", &lib_s, "--json"]);
    assert_eq!(out.code, 0, "rollback to the repaired downloaded build succeeds; stdout={:?} stderr={:?}", out.stdout, out.stderr);
    assert_eq!(out.json()["to"], "v0.8.0", "{}", out.stdout);
    assert_eq!(active_name(&lib), "v0.8.0-cuda13");
    assert!(plinth_engines::build_manifest::verify(&new_root).is_ok(), "the repaired build still matches its manifest after rollback");
    assert_eq!(snapshot_tree(&root.join("bare-venv")), shared_before, "the shared Python is unchanged by rollback");
    // Go forward again to the later build, so the next rollback is tested against the tampered v0.8.0.
    let out = run(root, &["engine", "rollback", "basalt", "--library", &lib_s, "--json"]);
    assert_eq!(out.code, 0, "rollback to the later build succeeds; stdout={:?} stderr={:?}", out.stdout, out.stderr);
    assert_eq!(out.json()["to"], "v0.8.1", "{}", out.stdout);
    assert_eq!(active_name(&lib), "v0.8.1-cuda13");

    // Tamper rejection: a .venv added to the downloaded build is not exempt from its manifest, rollback is refused,
    // nothing switches, and the existing environment is not deleted.
    let rogue = new_root.join(".venv").join("Lib").join("site-packages");
    std::fs::create_dir_all(&rogue).unwrap();
    std::fs::write(rogue.join("example.txt"), b"x").unwrap();
    let out = run(root, &["engine", "rollback", "basalt", "--library", &lib_s]);
    assert_ne!(out.code, 0, "a .venv added to the downloaded build makes rollback refuse it; stdout={:?} stderr={:?}", out.stdout, out.stderr);
    let text = format!("{}\n{}", out.stdout, out.stderr);
    assert!(text.contains("not what Plinth installed") && text.contains(".venv/Lib/site-packages/example.txt"), "{text}");
    assert_eq!(active_name(&lib), "v0.8.1-cuda13");
    assert!(rogue.join("example.txt").is_file(), "the existing .venv is preserved, not deleted automatically");

    // A changed file covered by the manifest is refused the same way.
    std::fs::remove_dir_all(new_root.join(".venv")).unwrap();
    std::fs::write(new_root.join("uv.lock"), format!("{}# changed\n", lock_text())).unwrap();
    let out = run(root, &["engine", "rollback", "basalt", "--library", &lib_s]);
    assert_ne!(out.code, 0, "a changed manifest file makes rollback refuse it; stdout={:?} stderr={:?}", out.stdout, out.stderr);
    let text = format!("{}\n{}", out.stdout, out.stderr);
    assert!(text.contains("not what Plinth installed") && text.contains("uv.lock"), "{text}");
    assert_eq!(active_name(&lib), "v0.8.1-cuda13");
    assert!(marker.is_file(), "the user's isolated environment stays through rollback and refused tampering");
    assert_eq!(snapshot_tree(&root.join("bare-venv")), shared_before, "the shared Python stays unchanged through the whole chain");
}

/// A cross-volume referenced build keeps its files where the person has them: when its Python environment
/// fails, the guidance names that real source folder (where uv.lock and pyproject.toml are), not the library
/// record folder, and Plinth writes nothing into the source.
#[test]
fn cli_referenced_build_guidance_points_to_the_real_source_folder_without_touching_it() {
    let Some(py) = python() else {
        eprintln!("no Python here: the referenced build CLI test is skipped");
        return;
    };
    let exe = fake_engine();
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let lib = root.join("lib");
    std::fs::create_dir_all(root.join("data")).unwrap();
    let Some(bare_py) = venv(&py, &root.join("bare-venv")) else {
        eprintln!("python -m venv is not available: the referenced build CLI test is skipped");
        return;
    };
    write_old_build(&lib, &exe, &bare_py);
    let source = root.join("source v0.8.0");
    std::fs::create_dir_all(source.join("bin")).unwrap();
    std::fs::write(source.join("bin").join("basalt.exe"), &exe).unwrap();
    std::fs::write(source.join("bin").join("version.txt"), b"v0.8.0").unwrap();
    std::fs::write(source.join("uv.lock"), lock_text()).unwrap();
    std::fs::write(source.join("pyproject.toml"), PYPROJECT).unwrap();
    let record = lib.join("engines").join("basalt").join("v0.8.0-cuda13");
    std::fs::create_dir_all(&record).unwrap();
    std::fs::write(
        record.join("engine.json"),
        serde_json::json!({
            "engine": "basalt", "version": "v0.8.0", "backend": "cuda13", "commit": null, "mode": "referenced",
            "server_exe": source.join("bin").join("basalt.exe").to_string_lossy(),
            "bin_dir": source.join("bin").to_string_lossy(),
            "components": { "python": bare_py.to_string_lossy() },
            "imported_from": source.to_string_lossy(), "created_at": "2026-01-01T00:00:00.000Z"
        })
        .to_string(),
    )
    .unwrap();
    plinth_engines::active::write(
        &plinth_engines::Library::new(lib.clone()),
        plinth_engines::EngineId::Basalt,
        "v0.6.2-cuda13",
        Some("v0.8.0-cuda13"),
        "test",
    )
    .unwrap();
    assert!(!record.join("uv.lock").exists(), "the library record folder holds no project files");
    let source_before = snapshot_tree(&source);
    let lib_s = lib.to_string_lossy().into_owned();

    let out = run(root, &["engine", "rollback", "basalt", "--library", &lib_s]);
    assert_ne!(out.code, 0, "rollback refuses the build whose Python environment fails; stdout={:?} stderr={:?}", out.stdout, out.stderr);
    let text = format!("{}\n{}", out.stdout, out.stderr);
    let source_s = source.to_string_lossy().into_owned();
    assert!(text.contains("uv sync --locked") && text.contains(&source_s), "the guidance names the real source folder: {text}");
    assert!(!text.contains(&record.to_string_lossy().to_string()), "the guidance does not point at the library record folder: {text}");
    assert_eq!(snapshot_tree(&source), source_before, "the source folder is not modified");
    assert!(!source.join(".venv").exists(), "Plinth did not create an environment in the source folder");
    assert_eq!(active_name(&lib), "v0.6.2-cuda13");
}

/// Author comment 7800837291 / independent review: a regular file sitting at the intended isolated recovery folder
/// must make preparation fail precisely. The update must not claim Plinth put `uv.lock`/`pyproject.toml` there or
/// tell the user to run `uv sync --locked` in that unprepared path; the user's file and the old build stay untouched.
#[test]
fn cli_blocked_isolated_environment_reports_preparation_failure_not_a_success_instruction() {
    let Some(py) = python() else {
        eprintln!("no Python here: the blocked isolated environment CLI test is skipped");
        return;
    };
    let exe = fake_engine();
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let lib = root.join("my lib");
    std::fs::create_dir_all(root.join("data")).unwrap();
    let Some(bare_py) = venv(&py, &root.join("bare-venv")) else {
        eprintln!("python -m venv is not available: the blocked isolated environment CLI test is skipped");
        return;
    };
    write_old_build(&lib, &exe, &bare_py);
    let (engine_name, engine_bytes) = basalt_package_with_exe(&exe);
    let (conv_name, conv_bytes) = converter_package_working();
    let server = start_server();
    server.files.lock().unwrap().insert(engine_name.clone(), engine_bytes.clone());
    server.files.lock().unwrap().insert(conv_name.clone(), conv_bytes.clone());
    std::fs::write(root.join("data").join("settings.json"), serde_json::json!({ "github_mirrors": [server.base.clone()], "proxy": null }).to_string()).unwrap();
    cache_release(&lib, &server.base, (&engine_name, &engine_bytes), (&conv_name, &conv_bytes));

    let recovery = lib.join("venvs").join("basalt").join("v0.8.0-cuda13");
    std::fs::create_dir_all(recovery.parent().unwrap()).unwrap();
    std::fs::write(&recovery, b"a user's own file, keep it").unwrap();
    let venvs_before = snapshot_tree(&lib.join("venvs"));
    let lib_s = lib.to_string_lossy().into_owned();
    let out = run(root, &["engine", "update", "basalt", "--library", &lib_s, "--json"]);
    assert_eq!(out.code, 6, "a failed update exits 6; stdout={:?} stderr={:?}", out.stdout, out.stderr);
    let rep = out.json();
    assert_eq!(rep["outcome"], "failed", "{rep}");
    let msg = rep["message"].as_str().unwrap_or_default();
    assert!(msg.contains(&recovery.to_string_lossy().to_string()), "the failure names the blocking path: {msg}");
    assert!(msg.contains("could not prepare") || msg.contains("not a folder"), "the failure reports that preparation failed: {msg}");
    assert!(!msg.contains("Plinth put `uv.lock`") && !msg.contains("Plinth put uv.lock"), "the message does not claim the files were put there: {msg}");
    assert!(!msg.contains("in the isolated environment folder"), "the message does not tell the user to repair in the unprepared folder: {msg}");
    assert_eq!(std::fs::read(&recovery).unwrap(), b"a user's own file, keep it");
    assert_eq!(snapshot_tree(&lib.join("venvs")), venvs_before, "the existing recovery path is unchanged");
    assert_eq!(engine_folders(&lib), ["v0.6.2-cuda13"], "the old build stays and no half-made build remains");
    assert!(lib.join("downloads").join(&engine_name).is_file(), "the verified package stays in downloads");
    assert!(bare_py.is_file(), "the user's bare Python is untouched");
}

/// Item 3: a real cross-volume official import through the public CLI creates a `manifest:false` referenced record.
/// Its import output and the rollback refusal both point recovery at the real source folder (where `uv.lock` and
/// `pyproject.toml` are) and never write to it; the safety refusal for a new manifest-less record stays in place.
#[test]
fn cli_cross_volume_referenced_import_guides_to_real_source_without_writing_and_keeps_safety() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let drive_of = |p: &Path| -> char {
        let s = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()).to_string_lossy().to_string();
        let s = s.strip_prefix("\\\\?\\").unwrap_or(&s);
        s.chars().next().unwrap_or('?').to_ascii_uppercase()
    };
    let other = other_volume_tempdir(root).unwrap_or_else(|| {
        panic!("the real cross-volume CLI import test needs a second writable volume besides {}", root.display())
    });
    let root_drive = drive_of(root);
    let other_drive = drive_of(other.path());
    assert_ne!(root_drive, other_drive, "the cross-volume fixture really lives on another volume: root={root_drive} other={other_drive}");
    let lib = root.join("lib cross");
    std::fs::create_dir_all(root.join("data")).unwrap();
    let (engine_name, engine_bytes) = basalt_package();
    let (conv_name, conv_bytes) = converter_package();
    let server = start_server();
    server.files.lock().unwrap().insert(engine_name.clone(), engine_bytes.clone());
    server.files.lock().unwrap().insert(conv_name.clone(), conv_bytes.clone());
    std::fs::write(root.join("data").join("settings.json"), serde_json::json!({ "github_mirrors": [server.base.clone()], "proxy": null }).to_string()).unwrap();
    cache_release(&lib, &server.base, (&engine_name, &engine_bytes), (&conv_name, &conv_bytes));

    let source = unpack(&engine_bytes, other.path());
    assert_eq!(drive_of(&source), other_drive, "the unpacked official source is on the second volume");
    assert_eq!(drive_of(&lib), root_drive, "the library is on the first volume");
    let source_before = snapshot_tree(&source);
    let lib_s = lib.to_string_lossy().into_owned();
    let source_s = source.to_string_lossy().into_owned();
    let out = run(
        root,
        &[
            "engine", "import", "--engine", "basalt", "--verify-official", &source_s,
            "--release", "v0.8.0", "--library", &lib_s, "--yes", "--json",
        ],
    );
    assert_eq!(out.code, 0, "the real cross-volume official import succeeds; stdout={:?} stderr={:?}", out.stdout, out.stderr);
    let imported = out.last_json();
    assert_eq!(imported["imported"]["mode"], "referenced", "{imported}");
    let record = PathBuf::from(imported["imported"]["root"].as_str().expect("the imported record root"));
    assert_eq!(record, lib.join("engines").join("basalt").join("v0.8.0-cuda13"));
    assert!(!record.join("uv.lock").exists() && !record.join("pyproject.toml").exists(), "the library record folder holds no project files");
    let engine_json: Value = serde_json::from_slice(&std::fs::read(record.join("engine.json")).unwrap()).unwrap();
    assert_eq!(engine_json["mode"], "referenced", "{engine_json}");
    assert_eq!(engine_json["manifest"], false, "a real official cross-volume import records manifest:false: {engine_json}");
    assert_eq!(PathBuf::from(engine_json["imported_from"].as_str().unwrap()).canonicalize().unwrap(), source.canonicalize().unwrap());
    let notes = imported["notes"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ")).unwrap_or_default();
    assert!(notes.contains("uv sync --locked") && notes.contains(&source_s), "the import result guides repair at the real source folder: {notes}");
    assert!(!notes.contains(&record.to_string_lossy().to_string()), "the import repair guidance does not point at the library record folder: {notes}");
    assert_eq!(snapshot_tree(&source), source_before, "the source folder has zero writes");
    assert!(!source.join(".venv").exists(), "Plinth did not create an environment in the source folder");

    // Make the referenced build the previous build and roll back towards it: the safety refusal stays, and its recovery
    // guidance still names the real source folder with the valid `uv sync --locked` command there.
    write_old_build(&lib, BASIC_EXE, Path::new("C:/plinth-test-not-a-python/python.exe"));
    plinth_engines::active::write(
        &plinth_engines::Library::new(lib.clone()),
        plinth_engines::EngineId::Basalt,
        "v0.6.2-cuda13",
        Some("v0.8.0-cuda13"),
        "test",
    )
    .unwrap();
    let out = run(root, &["engine", "rollback", "basalt", "--library", &lib_s]);
    assert_ne!(out.code, 0, "a new manifest:false record is still refused by the rollback safety check; stdout={:?} stderr={:?}", out.stdout, out.stderr);
    let text = format!("{}\n{}", out.stdout, out.stderr);
    assert!(text.contains("installed without an install manifest"), "the safety refusal is preserved: {text}");
    assert!(text.contains(&source_s) && text.contains("uv sync --locked"), "the refusal recovery guidance names the real source folder: {text}");
    assert!(!text.contains(&record.to_string_lossy().to_string()), "the refusal guidance does not point at the library record folder: {text}");
    assert_eq!(active_name(&lib), "v0.6.2-cuda13");
    assert_eq!(snapshot_tree(&source), source_before, "rollback refusal did not write to the source folder");
    eprintln!(
        "basalt_v080_update: cross-volume referenced import reached all assertions: root_volume={root_drive} other_volume={other_drive} mode=referenced manifest=false source_untouched=true rollback_refused=true"
    );
}

/// Item 1 end to end through the public CLI: after the user explicitly moves the library, the repaired v0.8.0
/// isolated environment moved with it; with the old library location removed, rollback to the old build and back
/// to v0.8.0 both succeed, the moved interpreter is the selected one, and the build manifest stays intact.
#[test]
fn cli_library_move_carries_repaired_environment_and_keeps_rollback_and_manifest() {
    let Some(py) = python() else {
        eprintln!("no Python here: the moved library CLI test is skipped");
        return;
    };
    let exe = fake_engine();
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let lib = root.join("old lib");
    std::fs::create_dir_all(root.join("data")).unwrap();
    let Some(bare_py) = venv(&py, &root.join("bare-venv")) else {
        eprintln!("python -m venv is not available: the moved library CLI test is skipped");
        return;
    };
    write_old_build(&lib, &exe, &bare_py);
    let (engine_name, engine_bytes) = basalt_package_with_exe(&exe);
    let (conv_name, conv_bytes) = converter_package_working();
    let server = start_server();
    server.files.lock().unwrap().insert(engine_name.clone(), engine_bytes.clone());
    server.files.lock().unwrap().insert(conv_name.clone(), conv_bytes.clone());
    std::fs::write(root.join("data").join("settings.json"), serde_json::json!({ "github_mirrors": [server.base.clone()], "proxy": null }).to_string()).unwrap();
    cache_release(&lib, &server.base, (&engine_name, &engine_bytes), (&conv_name, &conv_bytes));
    let lib_s = lib.to_string_lossy().into_owned();
    let out = run(root, &["engine", "update", "basalt", "--library", &lib_s, "--json"]);
    assert_eq!(out.code, 6, "the bare Python blocks the update; stdout={:?} stderr={:?}", out.stdout, out.stderr);
    let recovery = lib.join("venvs").join("basalt").join("v0.8.0-cuda13");
    let Some(_recovery_py) = venv(&py, &recovery.join(".venv")) else {
        eprintln!("python -m venv is not available: the moved library CLI test is skipped");
        return;
    };
    install_packages(&recovery.join(".venv").join("Lib").join("site-packages"));
    let out = run(root, &["engine", "update", "basalt", "--library", &lib_s, "--json"]);
    assert_eq!(out.code, 0, "the repaired update succeeds; stdout={:?} stderr={:?}", out.stdout, out.stderr);
    assert_eq!(active_name(&lib), "v0.8.0-cuda13");
    let build_before = snapshot_tree(&lib.join("engines/basalt/v0.8.0-cuda13"));
    let recovery_before = snapshot_tree(&recovery);
    assert!(plinth_engines::build_manifest::verify(&lib.join("engines/basalt/v0.8.0-cuda13")).is_ok());

    let moved = root.join("moved lib");
    let plan = plinth_runtime::plan_move_with(&lib, &moved, plinth_runtime::MoveOptions { force_copy: true, available_bytes: None }).unwrap();
    assert!(plan.dirs.iter().any(|d| d == "venvs"), "the move plan includes venvs: {:?}", plan.dirs);
    plinth_runtime::move_library(&plan, &plinth_runtime::NullMoveSink, &plinth_runtime::CancelToken::default()).unwrap();
    assert!(lib.join("venvs").is_dir(), "the old library keeps its verified copy at the old path");
    assert_eq!(snapshot_tree(&lib.join("venvs").join("basalt").join("v0.8.0-cuda13")), recovery_before, "the kept old environment copy is byte for byte intact");
    assert_eq!(snapshot_tree(&lib.join("engines/basalt/v0.8.0-cuda13")), build_before, "the kept old build copy is byte for byte intact");
    std::fs::remove_dir_all(&lib).unwrap();
    assert!(!lib.exists(), "the old location is unavailable");
    let moved_s = moved.to_string_lossy().into_owned();
    let moved_recovery = moved.join("venvs").join("basalt").join("v0.8.0-cuda13");
    let moved_build = moved.join("engines/basalt/v0.8.0-cuda13");
    assert_eq!(snapshot_tree(&moved_recovery), recovery_before, "the repaired environment moved byte for byte");
    assert_eq!(snapshot_tree(&moved_build), build_before, "the downloaded build folder is unchanged by the move");
    assert!(!moved_build.join(".venv").exists(), "no .venv is inside the moved downloaded build");
    assert!(plinth_engines::build_manifest::verify(&moved_build).is_ok(), "the manifest still verifies at the new root");
    let moved_installed = plinth_engines::engine_build::installed_from(&moved_build).expect("the moved record parses");
    let expected_py = moved_recovery.join(".venv").join("Scripts").join("python.exe");
    let dirs = plinth_engines::engine_build::dll_search_dirs(&moved_installed);
    assert!(dirs.iter().any(|d| d == expected_py.parent().unwrap()), "the launch path selects the moved environment: {dirs:?}");
    assert!(!dirs.iter().any(|d| d.starts_with(&lib)), "the launch path no longer points at the old library: {dirs:?}");
    let py_out = Command::new(&expected_py).args(["-B", "-c", "import sys; print(sys.prefix)"]).output().unwrap();
    assert!(py_out.status.success(), "{}", String::from_utf8_lossy(&py_out.stderr));
    let prefix = String::from_utf8_lossy(&py_out.stdout).trim().to_string();
    assert!(prefix.to_ascii_lowercase().contains(&moved.to_string_lossy().to_ascii_lowercase()), "the moved interpreter reports the new prefix: {prefix}");
    assert!(!prefix.to_ascii_lowercase().contains(&lib.to_string_lossy().to_ascii_lowercase()), "the moved interpreter does not use the old location: {prefix}");

    let out = run(root, &["engine", "rollback", "basalt", "--library", &moved_s, "--json"]);
    assert_eq!(out.code, 0, "rollback to the old build works with the old library gone; stdout={:?} stderr={:?}", out.stdout, out.stderr);
    assert_eq!(out.json()["to"], "v0.6.2", "{}", out.stdout);
    assert_eq!(active_name(&moved), "v0.6.2-cuda13");
    assert!(plinth_engines::build_manifest::verify(&moved_build).is_ok());
    let out = run(root, &["engine", "rollback", "basalt", "--library", &moved_s, "--json"]);
    assert_eq!(out.code, 0, "rollback back to the moved repaired build works (its environment still satisfies uv.lock); stdout={:?} stderr={:?}", out.stdout, out.stderr);
    assert_eq!(out.json()["to"], "v0.8.0", "{}", out.stdout);
    assert_eq!(active_name(&moved), "v0.8.0-cuda13");
    assert!(plinth_engines::build_manifest::verify(&moved_build).is_ok());
    assert_eq!(snapshot_tree(&moved_recovery), recovery_before, "rollback leaves the moved environment untouched");
    assert!(!lib.exists(), "the old location stays gone");
}
