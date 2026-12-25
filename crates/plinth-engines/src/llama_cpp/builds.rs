//! Finding, importing and installing llama.cpp builds.

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::collections::HashMap;
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};

use super::catalog;
use crate::adapter::{Progress, ProgressEvent};
use crate::download::{DownloadRequest, Downloader};
use crate::error::{Error, IoContext, Result};
use crate::library::{utc_iso, Library};
use crate::mirrors::EngineMirrors;
use crate::platform::{self, HostPlatform};
use crate::types::*;

/// The server executable's file name on this platform (`llama-server.exe` on Windows,
/// `llama-server` on Linux). Kept as a constant for the Windows spelling in messages; new code
/// goes through [`server_exe_name`].
pub const SERVER_EXE: &str = "llama-server.exe";

/// The server executable's file name on this platform.
pub fn server_exe_name() -> String {
    platform::exe_file("llama-server")
}

/// The server executable's file name in `dir`, whichever spelling is there (a build folder found
/// on disk may carry either), or this platform's spelling when neither is.
pub fn server_exe_in(dir: &Path) -> PathBuf {
    for name in ["llama-server.exe", "llama-server"] {
        let p = dir.join(name);
        if p.is_file() {
            return p;
        }
    }
    dir.join(server_exe_name())
}
const ENGINE_JSON: &str = "engine.json";

/// What `<build dir>/engine.json` records.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct EngineJson {
    engine: EngineId,
    version: String,
    backend: Backend,
    commit: Option<String>,
    mode: InstallMode,
    /// Present for `Referenced` builds: where the files really are.
    external_dir: Option<PathBuf>,
    /// Present for imports: the folder they came from.
    imported_from: Option<PathBuf>,
    created_at: String,
    /// Present for builds Plinth downloaded from a release it looked up itself (an update).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source: Option<Provenance>,
}

/// Where a downloaded build came from, kept in its ngine.json for the record.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Provenance {
    /// The GitHub release the files belong to (1.1.1, or the build tag itself).
    pub release: String,
    pub assets: Vec<ProvenanceAsset>,
    /// Which address answered the release lookup (an official or a mirror address).
    pub metadata_via: String,
    /// Every file of the unpacked build when it was installed (after its start-up test). A build is reused
    /// by a later update only while its files are still exactly these.
    #[serde(default)]
    pub files: Vec<FileRecord>,
}

/// One file of a downloaded build: path below the build folder (`/` separators), size, SHA-256.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRecord {
    pub path: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProvenanceAsset {
    pub name: String,
    pub size: u64,
    pub sha256: String,
    /// Where the checksum came from (`pinned`, `github_official`, `mirror_only`).
    #[serde(default)]
    pub trust: Option<crate::update::ChecksumTrust>,
}

/// Names a CUDA kernel library imports from the CUDA runtime for one major version. A Windows PE import
/// table and an ELF string table both store them as NUL-terminated ASCII strings.
const CUDA13_RUNTIME_IMPORTS: &[&str] = &[
    "cudart64_13.dll", "cublas64_13.dll", "cublasLt64_13.dll", "nvrtc64_130_0.dll",
    "libcudart.so.13", "libcublas.so.13", "libcublasLt.so.13",
];
const CUDA12_RUNTIME_IMPORTS: &[&str] = &[
    "cudart64_12.dll", "cublas64_12.dll", "cublasLt64_12.dll", "nvrtc64_120_0.dll",
    "libcudart.so.12", "libcublas.so.12", "libcublasLt.so.12",
];

type CudaProbeKey = (PathBuf, u64, Option<SystemTime>);

fn cuda_binary_cache() -> &'static Mutex<HashMap<CudaProbeKey, Option<u32>>> {
    static C: OnceLock<Mutex<HashMap<CudaProbeKey, Option<u32>>>> = OnceLock::new();
    C.get_or_init(Default::default)
}

/// Whether `bytes` holds `name` as a NUL-delimited ASCII string, the form a PE import table or an ELF
/// string table uses. A folder name or a longer message containing the same letters is not evidence.
fn contains_bounded_name(bytes: &[u8], name: &str) -> bool {
    let needle = name.as_bytes();
    if needle.is_empty() || needle.len() > bytes.len() {
        return false;
    }
    let first = needle[0].to_ascii_lowercase();
    for i in 0..=bytes.len() - needle.len() {
        if bytes[i].to_ascii_lowercase() != first {
            continue;
        }
        let after = i + needle.len();
        let before_ok = i == 0 || bytes[i - 1] == 0;
        let after_ok = after == bytes.len() || bytes[after] == 0;
        if before_ok && after_ok && bytes[i..after].eq_ignore_ascii_case(needle) {
            return true;
        }
    }
    false
}

fn cuda_major_in_binary(path: &Path) -> Option<u32> {
    let meta = std::fs::metadata(path).ok()?;
    let key: CudaProbeKey = (path.to_path_buf(), meta.len(), meta.modified().ok());
    if let Some(answer) = cuda_binary_cache().lock().ok().and_then(|m| m.get(&key).copied()) {
        return answer;
    }
    // Read in bounded chunks with an overlap so a large ggml-cuda binary never has to fit in memory at once,
    // while a string crossing a chunk boundary is still found.
    const CHUNK: usize = 1 << 20;
    const OVERLAP: usize = 64;
    let mut buf = vec![0u8; CHUNK + OVERLAP];
    let mut filled = 0usize;
    let mut has13 = false;
    let mut has12 = false;
    let answer = match File::open(path) {
        Ok(mut file) => {
            loop {
                let n = match file.read(&mut buf[filled..]) {
                    Ok(n) => n,
                    Err(_) => break None,
                };
                if n == 0 {
                    break match (has13, has12) {
                        (true, _) => Some(13),
                        (false, true) => Some(12),
                        (false, false) => None,
                    };
                }
                let end = filled + n;
                let slice = &buf[..end];
                if !has13 && CUDA13_RUNTIME_IMPORTS.iter().any(|name| contains_bounded_name(slice, name)) {
                    has13 = true;
                }
                if !has12 && CUDA12_RUNTIME_IMPORTS.iter().any(|name| contains_bounded_name(slice, name)) {
                    has12 = true;
                }
                if has13 {
                    break Some(13);
                }
                if has12 {
                    break Some(12);
                }
                let keep = end.min(OVERLAP);
                buf.copy_within(end - keep..end, 0);
                filled = keep;
            }
        }
        Err(_) => None,
    };
    if let Ok(mut m) = cuda_binary_cache().lock() {
        m.insert(key, answer);
    }
    answer
}

fn cuda_major_in_runtime_files(dir: &Path) -> Option<u32> {
    let mut has13 = false;
    let mut has12 = false;
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            if !e.file_type().is_ok_and(|t| t.is_file()) {
                continue;
            }
            let name = e.file_name().to_string_lossy().to_ascii_lowercase();
            if name.contains("64_13.dll") || name.contains(".so.13") {
                has13 = true;
            }
            if name.contains("64_12.dll") || name.contains(".so.12") {
                has12 = true;
            }
        }
    }
    match (has13, has12) {
        (true, _) => Some(13),
        (false, true) => Some(12),
        (false, false) => None,
    }
}

/// The CUDA major version a llama.cpp build needs, read from the build's own files: first the runtime
/// library names its `ggml-cuda` library imports, then the versioned CUDA runtime files beside it. The
/// folder name is never consulted. `None` means there is no static evidence either way.
pub(crate) fn cuda_major_from_dir(dir: &Path) -> Option<u32> {
    for lib in ["ggml-cuda.dll", "ggml-cuda.so", "libggml-cuda.so"] {
        let path = dir.join(lib);
        if path.is_file() {
            if let Some(major) = cuda_major_in_binary(&path) {
                return Some(major);
            }
        }
    }
    cuda_major_in_runtime_files(dir)
}

fn backend_of(dir: &Path) -> Backend {
    let has = |n: &str| dir.join(n).is_file();
    // Windows DLLs and Linux shared objects name the same libraries differently (`ggml-cuda.dll` /
    // `libggml-cuda.so`, `cudart64_13.dll` / `libcudart.so.13`): either spelling identifies the build.
    if has("ggml-cuda.dll") || has("libggml-cuda.so") {
        match cuda_major_from_dir(dir) {
            Some(13) => Backend::Cuda13,
            _ => Backend::Cuda12,
        }
    } else if has("ggml-vulkan.dll") || has("libggml-vulkan.so") {
        Backend::Vulkan
    } else {
        Backend::Cpu
    }
}

/// Runs `llama-server --version` with a timeout and returns (build number, commit).
///
/// On Linux the loader must find the build's own libraries: they sit beside the executable, so
/// the executable's folder goes on `LD_LIBRARY_PATH` (and the cwd stays the temp folder, never the
/// build folder, so a `--version` probe writes nothing into it).
pub(crate) fn read_version(exe: &Path) -> Option<(String, Option<String>)> {
    plinth_runtime::dialogs::no_system_error_dialogs();
    let mut cmd = Command::new(exe);
    cmd.arg("--version")
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if !cfg!(windows) {
        if let Some(dir) = exe.parent() {
            let mut dirs = vec![dir.to_path_buf()];
            if let Some(have) = std::env::var_os("LD_LIBRARY_PATH") {
                dirs.extend(std::env::split_paths(&have));
            }
            if let Ok(v) = std::env::join_paths(dirs) {
                cmd.env("LD_LIBRARY_PATH", v);
            }
        }
    }
    let mut child = cmd.spawn().ok()?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed() < Duration::from_secs(15) => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let mut text = String::new();
    if let Some(mut o) = child.stdout.take() {
        let _ = o.read_to_string(&mut text);
    }
    if let Some(mut e) = child.stderr.take() {
        let _ = e.read_to_string(&mut text);
    }
    parse_version(&text)
}

pub(crate) fn parse_version(text: &str) -> Option<(String, Option<String>)> {
    // "version: 1.1.0-dev (build 12971, commit b9fcf77a4)"
    let i = text.find("build ")?;
    let digits: String = text[i + 6..].chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() {
        return None;
    }
    let commit = text
        .find("commit ")
        .map(|j| text[j + 7..].chars().take_while(char::is_ascii_alphanumeric).collect::<String>())
        .filter(|c| !c.is_empty());
    Some((format!("b{digits}"), commit))
}

pub(crate) fn dir_size(dir: &Path) -> u64 {
    std::fs::read_dir(dir)
        .map(|rd| rd.flatten().filter_map(|e| e.metadata().ok()).filter(|m| m.is_file()).map(|m| m.len()).sum())
        .unwrap_or(0)
}

/// Looks at one folder. Read-only apart from running `llama-server --version`.
pub fn detect(dir: &Path, origin: &str) -> Option<FoundBuild> {
    let exe = server_exe_in(dir);
    if !exe.is_file() {
        return None;
    }
    let (version, commit) = read_version(&exe)?;
    Some(FoundBuild {
        engine: EngineId::LlamaCpp,
        version,
        backend: backend_of(dir),
        root: dir.to_path_buf(),
        server_exe: exe,
        commit,
        origin: origin.to_string(),
        size_bytes: dir_size(dir),
        components: Default::default(),
        recognition: None,
        missing: Vec::new(),
    })
}

/// The version of a build from what is on disk, without running it: the receipt an import writes (`engine.json`), else the
/// release-style name of the folder (`llama-b12971-bin-win-cuda-12.4-x64`).
fn version_from_disk(dir: &Path) -> Option<String> {
    if let Some(j) = std::fs::read(dir.join(ENGINE_JSON)).ok().and_then(|b| serde_json::from_slice::<EngineJson>(&b).ok()) {
        if !j.version.trim().is_empty() {
            return Some(j.version);
        }
    }
    let names = [dir.file_name(), dir.parent().and_then(Path::file_name)];
    names.into_iter().flatten().find_map(|n| {
        let name = n.to_string_lossy();
        name.split(|c: char| !c.is_ascii_alphanumeric()).find_map(|t| {
            let digits = t.strip_prefix(['b', 'B'])?;
            (digits.len() >= 3 && digits.chars().all(|c| c.is_ascii_digit())).then(|| format!("b{digits}"))
        })
    })
}

/// Looks at one folder from what is on disk alone: the executable's name, the receipt or the release-style folder name for the
/// version, the runtime DLLs for the backend. It runs nothing.
pub fn detect_static(dir: &Path, origin: &str) -> Option<FoundBuild> {
    let exe = server_exe_in(dir);
    if !exe.is_file() {
        return None;
    }
    Some(FoundBuild {
        engine: EngineId::LlamaCpp,
        version: version_from_disk(dir).unwrap_or_else(|| UNKNOWN_VERSION.to_string()),
        backend: backend_of(dir),
        root: dir.to_path_buf(),
        server_exe: exe,
        commit: None,
        origin: origin.to_string(),
        size_bytes: dir_size(dir),
        components: Default::default(),
        recognition: None,
        missing: Vec::new(),
    })
}

/// The version [`detect_static`] lists for a build whose receipt and folder name name none: only a real start or an import reads it,
/// by running `llama-server --version` (a preview runs nothing).
pub const UNKNOWN_VERSION: &str = "unknown";

/// Scans each folder and its direct sub-folders, running each build it finds (`detect`).
pub fn scan(dirs: &[(PathBuf, String)]) -> Vec<FoundBuild> {
    scan_with(dirs, detect)
}

/// [`scan`] from what is on disk alone: no build is started ([`detect_static`]).
pub fn scan_static(dirs: &[(PathBuf, String)]) -> Vec<FoundBuild> {
    scan_with(dirs, detect_static)
}

fn scan_with(dirs: &[(PathBuf, String)], detect: impl Fn(&Path, &str) -> Option<FoundBuild>) -> Vec<FoundBuild> {
    let mut out: Vec<FoundBuild> = Vec::new();
    let mut seen: Vec<PathBuf> = Vec::new();
    let mut check = |d: &Path, origin: &str, out: &mut Vec<FoundBuild>| {
        let key = std::fs::canonicalize(d).unwrap_or_else(|_| d.to_path_buf());
        if seen.contains(&key) {
            return;
        }
        seen.push(key);
        if let Some(b) = detect(d, origin) {
            out.push(b);
        }
    };
    for (d, origin) in dirs {
        check(d, origin, &mut out);
        if let Ok(rd) = std::fs::read_dir(d) {
            for e in rd.flatten() {
                if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                    check(&e.path(), origin, &mut out);
                }
            }
        }
    }
    out
}

/// Folders on `PATH` that hold a `llama-server` (`.exe` on Windows).
pub fn path_dirs() -> Vec<PathBuf> {
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).filter(|d| server_exe_in(d).is_file()).collect())
        .unwrap_or_default()
}

fn write_json(path: &Path, v: &impl Serialize) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(v).map_err(|source| Error::Json { path: path.to_path_buf(), source })?;
    std::fs::write(path, bytes).at(path)
}

pub(crate) fn installed_from(dir: &Path) -> Option<InstalledBuild> {
    let j: EngineJson = serde_json::from_slice(&std::fs::read(dir.join(ENGINE_JSON)).ok()?).ok()?;
    let bin_dir = match (&j.mode, &j.external_dir) {
        (InstallMode::Referenced, Some(ext)) => ext.clone(),
        _ => dir.to_path_buf(),
    };
    let server_exe = server_exe_in(&bin_dir);
    server_exe.is_file().then(|| InstalledBuild {
        build: BuildRef { engine: j.engine, version: j.version, backend: j.backend },
        root: dir.to_path_buf(),
        bin_dir,
        server_exe,
        mode: j.mode,
        commit: j.commit,
        components: Default::default(),
    })
}

/// Builds already in the library. The active build (see [`crate::active`]) comes first; the rest
/// follow best first (backend rank, then newest). Folders with a `.` in their name (`*.installing`)
/// are unfinished installs and are skipped.
pub fn installed(lib: &Library) -> Vec<InstalledBuild> {
    let mut v: Vec<InstalledBuild> = std::fs::read_dir(lib.engines_dir(EngineId::LlamaCpp))
        .map(|rd| {
            rd.flatten()
                .filter(|e| !e.file_name().to_string_lossy().contains('.'))
                .filter_map(|e| installed_from(&e.path()))
                .collect()
        })
        .unwrap_or_default();
    v.sort_by(|a, b| {
        b.build
            .backend
            .rank()
            .cmp(&a.build.backend.rank())
            .then_with(|| version_num(&b.build.version).cmp(&version_num(&a.build.version)))
    });
    crate::active::put_active_first(lib, EngineId::LlamaCpp, &mut v);
    v
}

fn version_num(v: &str) -> u64 {
    v.trim_start_matches('b').parse().unwrap_or(0)
}

/// Hardlinks every file of an existing build into `<library>/engines/llama_cpp/<version>-<backend>/`.
/// Falls back to a reference when links are impossible (other volume). Never writes into the
/// source folder and never copies the files.
pub fn import(lib: &Library, found: &FoundBuild, sink: &dyn Progress) -> Result<InstalledBuild> {
    let build = BuildRef { engine: EngineId::LlamaCpp, version: found.version.clone(), backend: found.backend };
    let dest = lib.build_dir(EngineId::LlamaCpp, &build.dir_name());
    if let Some(done) = installed_from(&dest) {
        return Ok(done);
    }
    std::fs::create_dir_all(&dest).at(&dest)?;
    let task = format!("import {}", build.dir_name());
    let mut linked = 0u64;
    let mut failure: Option<std::io::Error> = None;
    let entries: Vec<_> = std::fs::read_dir(&found.root).at(&found.root)?.flatten().collect();
    let total = entries.len() as u64;
    for e in &entries {
        if crate::engine_build::is_import_metadata_file(&e.file_name().to_string_lossy()) || !e.file_type().is_ok_and(|t| t.is_file()) {
            continue; // top-level files only: llama.cpp release zips are flat
        }
        if let Err(err) = std::fs::hard_link(e.path(), dest.join(e.file_name())) {
            failure = Some(err);
            break;
        }
        linked += 1;
        sink.event(ProgressEvent { task: task.clone(), done_bytes: linked, total_bytes: Some(total), message: None });
    }
    let (mode, external) = match failure {
        None => (InstallMode::Hardlinked, None),
        Some(_) => {
            // Remove only the links we made; the originals are untouched.
            for e in std::fs::read_dir(&dest).at(&dest)?.flatten() {
                let _ = std::fs::remove_file(e.path());
            }
            (InstallMode::Referenced, Some(found.root.clone()))
        }
    };
    write_json(
        &dest.join(ENGINE_JSON),
        &EngineJson {
            engine: EngineId::LlamaCpp,
            version: found.version.clone(),
            backend: found.backend,
            commit: found.commit.clone(),
            mode,
            external_dir: external,
            imported_from: Some(found.root.clone()),
            created_at: utc_iso(std::time::SystemTime::now()),
            source: None,
        },
    )?;
    installed_from(&dest).ok_or_else(|| Error::NoBuild { engine: "llama.cpp".into() })
}

/// Downloads the pinned assets for `build`, checks each SHA-256, unpacks them into one folder.
///
/// Every file is fetched through `mirrors` first (every mirror in order, the official address last), so the first
/// install of this engine works on a network that cannot reach `github.com`. The mirror only carries bytes: the pinned
/// size and SHA-256 are what the file is checked against, so a mirror that serves something else is refused and the
/// next source is tried.
pub fn install(lib: &Library, dl: &dyn Downloader, build: &BuildRef, mirrors: &EngineMirrors, sink: &dyn Progress) -> Result<InstalledBuild> {
    if build.engine != EngineId::LlamaCpp {
        return Err(Error::Unsupported(format!("{} is not a llama.cpp build", build.engine)));
    }
    if build.version != catalog::RELEASE {
        return Err(Error::Unsupported(format!(
            "only the pinned llama.cpp release {} can be installed (asked for {})",
            catalog::RELEASE, build.version
        )));
    }
    let dest = lib.build_dir(EngineId::LlamaCpp, &build.dir_name());
    if let Some(done) = installed_from(&dest) {
        // The build is in place, so this attempt succeeded: the archives an earlier attempt left in `downloads/`
        // (it failed after downloading them) are of no use to anyone now.
        remove_archives(lib, build.backend);
        return Ok(done);
    }
    let budget = lib.budget()?;
    if let Some(b) = &budget {
        // the zips and what they unpack to (binaries compress about 2:1; the unpacking asks again, exactly)
        let zips: u64 = catalog::assets(build.backend).iter().map(|a| a.size).sum();
        b.check(&format!("install llama.cpp {}", build.dir_name()), zips.saturating_mul(3))?;
    }
    let staging = dest.with_extension("installing");
    if staging.exists() {
        std::fs::remove_dir_all(&staging).at(&staging)?;
    }
    std::fs::create_dir_all(&staging).at(&staging)?;
    for a in catalog::assets(build.backend) {
        let zip_path = lib.downloads_dir().join(a.file);
        let urls = mirrors.candidates(&a.url());
        dl.download(&DownloadRequest { urls, dest: zip_path.clone(), expected_sha256: a.sha256.into(), expected_size: a.size }, sink).map_err(|e| match e {
            // The downloader names every source it tried; this adds which file of the install it was.
            Error::Download { url, reason } => Error::Download { url, reason: format!("{} ({}) could not be fetched: {reason}", a.file, a.size) },
            other => other,
        })?;
        sink.event(ProgressEvent { task: format!("unpack {}", a.file), done_bytes: 0, total_bytes: None, message: None });
        if let Err(e) = unpack_asset(&zip_path, &staging, budget.as_ref(), sink) {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(e);
        }
    }
    if !server_exe_in(&staging).is_file() {
        return Err(Error::Archive { archive: staging, reason: format!("no {} in the downloaded files", server_exe_name()) });
    }
    platform::make_executable(&server_exe_in(&staging));
    let commit = read_version(&server_exe_in(&staging)).and_then(|(_, c)| c);
    write_json(
        &staging.join(ENGINE_JSON),
        &EngineJson {
            engine: EngineId::LlamaCpp,
            version: build.version.clone(),
            backend: build.backend,
            commit,
            mode: InstallMode::Downloaded,
            external_dir: None,
            imported_from: None,
            created_at: utc_iso(std::time::SystemTime::now()),
            source: None,
        },
    )?;
    crate::fsretry::rename(&staging, &dest).at(&dest)?;
    // The result is in place and checked: the server executable, `engine.json`, and the folder under its final name.
    // Only now do the archives go; every failure above keeps them, so a retry unpacks the same files again instead
    // of downloading gigabytes a second time.
    let done = installed_from(&dest).ok_or_else(|| Error::NoBuild { engine: "llama.cpp".into() })?;
    remove_archives(lib, build.backend);
    Ok(done)
}

/// Removes the pinned archives of `backend` from `<library>/downloads`. Best effort: an archive that cannot be
/// deleted stays where it is (nothing about an install that already succeeded fails for it, and
/// `plinth cache scan` lists it), and a name another install has open is retried by its own install.
fn remove_archives(lib: &Library, backend: Backend) {
    for a in catalog::assets(backend) {
        let _ = std::fs::remove_file(lib.downloads_dir().join(a.file));
    }
}

/// Writes `engine.json` into an unpacked, already checked build folder and renames it to its final
/// name. Used by updates, after the new build passed its start-up test.
pub(crate) fn finalize_download(
    staging: &Path,
    dest: &Path,
    build: &BuildRef,
    commit: Option<String>,
    mut source: Provenance,
) -> Result<InstalledBuild> {
    source.files = hash_tree(staging)?;
    write_json(
        &staging.join(ENGINE_JSON),
        &EngineJson {
            engine: EngineId::LlamaCpp,
            version: build.version.clone(),
            backend: build.backend,
            commit,
            mode: InstallMode::Downloaded,
            external_dir: None,
            imported_from: None,
            created_at: utc_iso(std::time::SystemTime::now()),
            source: Some(source),
        },
    )?;
    crate::fsretry::rename(staging, dest).at(dest)?;
    installed_from(dest).ok_or_else(|| Error::NoBuild { engine: "llama.cpp".into() })
}

/// The product's own write path for a llama.cpp build, for other modules' tests: a staging folder holding
/// [`server_exe_name`] and any extra files, finalized exactly as [`install`] finalizes a download. The record it
/// leaves is the one `plinth engine install` and `plinth engine import` leave, so a test that needs "a library
/// Plinth itself put a build in" cannot drift from the shape every reader has to read. Nothing is downloaded and
/// nothing is run.
#[cfg(test)]
pub(crate) fn test_build(lib: &Library, version: &str, backend: Backend, extra_files: &[(&str, &[u8])]) -> InstalledBuild {
    let build = BuildRef { engine: EngineId::LlamaCpp, version: version.to_string(), backend };
    let dest = lib.build_dir(EngineId::LlamaCpp, &build.dir_name());
    let staging = lib.engines_dir(EngineId::LlamaCpp).join(format!(".{}.installing", build.dir_name()));
    std::fs::create_dir_all(&staging).unwrap();
    std::fs::write(staging.join(server_exe_name()), b"not a program").unwrap();
    for (name, bytes) in extra_files {
        std::fs::write(staging.join(name), bytes).unwrap();
    }
    let source = Provenance { release: version.to_string(), assets: Vec::new(), metadata_via: "a test".into(), files: Vec::new() };
    finalize_download(&staging, &dest, &build, None, source).expect("the test build is written the way an install writes one")
}

/// Every file below `dir` (except the install record itself), sorted by path.
pub(crate) fn hash_tree(dir: &Path) -> Result<Vec<FileRecord>> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<FileRecord>) -> Result<()> {
        for e in std::fs::read_dir(dir).at(dir)?.flatten() {
            let p = e.path();
            let ft = e.file_type().at(&p)?;
            if ft.is_dir() {
                walk(root, &p, out)?;
            } else if ft.is_file() {
                let rel = p.strip_prefix(root).unwrap_or(&p).components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/");
                if rel == ENGINE_JSON {
                    continue;
                }
                let size = e.metadata().at(&p)?.len();
                out.push(FileRecord { path: rel, size, sha256: crate::download::sha256_file(&p)? });
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out)?;
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

/// May an update switch to the build already in `dir` instead of downloading it again?
///
/// Only a build that an update of this program installed from a checksum Plinth could trust, for the same
/// release, whose files are still exactly the ones recorded. `assets` are the new release's files:
/// (name, size, the SHA-256 when it is a trusted one). `Err` is a sentence ending in a full stop.
pub(crate) fn check_reusable(dir: &Path, release: &str, assets: &[(String, u64, Option<String>)]) -> std::result::Result<(), String> {
    let j: EngineJson = std::fs::read(dir.join(ENGINE_JSON))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .ok_or_else(|| "its install record cannot be read.".to_string())?;
    if j.mode != InstallMode::Downloaded {
        return Err("it was not installed by an update (it was imported or linked by hand).".into());
    }
    let src = j.source.ok_or_else(|| "it has no record of the verified release it came from.".to_string())?;
    if src.release != release {
        return Err(format!("its record says it came from release {}, not {release}.", src.release));
    }
    if let Some(a) = src.assets.iter().find(|a| !a.trust.is_some_and(|t| t.is_trusted())) {
        return Err(format!("the checksum of {} was vouched for only by a download mirror.", a.name));
    }
    let mut names: Vec<&str> = src.assets.iter().map(|a| a.name.as_str()).collect();
    let mut want: Vec<&str> = assets.iter().map(|a| a.0.as_str()).collect();
    names.sort_unstable();
    want.sort_unstable();
    if names != want {
        return Err("its record lists other files than this release has.".into());
    }
    for (name, size, sha) in assets {
        let rec = src.assets.iter().find(|a| &a.name == name).expect("same names");
        if rec.size != *size || sha.as_deref().is_some_and(|s| !s.eq_ignore_ascii_case(&rec.sha256)) {
            return Err(format!("the recorded size or checksum of {name} is not the one this release has."));
        }
    }
    if src.files.is_empty() {
        return Err("its record has no list of files to check them against.".into());
    }
    let now = hash_tree(dir).map_err(|e| format!("its files could not be read ({e})."))?;
    if now != src.files {
        let changed = src.files.iter().find(|r| !now.contains(r)).map(|r| r.path.clone()).or_else(|| now.iter().find(|r| !src.files.contains(r)).map(|r| r.path.clone())).unwrap_or_default();
        return Err(format!("its files are not the ones that were installed ({changed} differs, is missing or was added)."));
    }
    Ok(())
}

/// Unpacks one pinned llama.cpp archive into `dest`: a zip (Windows, flat) or a tar.gz (Linux,
/// nested under one top folder — stripped, so the build folder holds the binaries directly, the
/// same shape both platforms' `engine.json` describes).
pub(crate) fn unpack_asset(archive: &Path, dest: &Path, budget: Option<&plinth_runtime::budget::Budget>, sink: &dyn Progress) -> Result<()> {
    if archive.extension().is_some_and(|e| e.eq_ignore_ascii_case("gz")) {
        crate::extract::extract_tar_gz_flat(archive, dest, &format!("unpack {}", archive.file_name().unwrap_or_default().to_string_lossy()), sink, budget).map(|_| ())
    } else {
        unzip(archive, dest, budget)
    }
}

/// Unpacks a zip. With a `budget` (`PLINTH_MAX_NEW_BYTES`) the unpacked size is asked for first,
/// every write is counted and the unpacking stops when the budget is gone; on any error the
/// counted bytes are given back (the caller removes the staging folder).
pub(crate) fn unzip(archive: &Path, dest: &Path, budget: Option<&plinth_runtime::budget::Budget>) -> Result<()> {
    let bad = |reason: String| Error::Archive { archive: archive.to_path_buf(), reason };
    let mut z = zip::ZipArchive::new(File::open(archive).at(archive)?).map_err(|e| bad(e.to_string()))?;
    let tally = match budget {
        Some(b) => {
            let planned: u64 = (0..z.len()).filter_map(|i| z.by_index_raw(i).ok().filter(|f| !f.is_dir()).map(|f| f.size())).sum();
            Some(b.begin(&format!("unpack {}", archive.file_name().unwrap_or_default().to_string_lossy()), planned)?)
        }
        None => None,
    };
    let result = (|| -> Result<()> {
    let mut buf = vec![0u8; 1 << 20];
    for i in 0..z.len() {
        let mut f = z.by_index(i).map_err(|e| bad(e.to_string()))?;
        // enclosed_name rejects absolute paths and `..` (zip-slip)
        let Some(rel) = f.enclosed_name() else {
            return Err(bad(format!("entry {:?} points outside the target folder", f.name())));
        };
        let out = dest.join(rel);
        if f.is_dir() {
            std::fs::create_dir_all(&out).at(&out)?;
            continue;
        }
        if let Some(p) = out.parent() {
            std::fs::create_dir_all(p).at(p)?;
        }
        let mut o = File::create(&out).at(&out)?;
        loop {
            let n = f.read(&mut buf).at(&out)?;
            if n == 0 {
                break;
            }
            o.write_all(&buf[..n]).at(&out)?;
            if let Some(t) = &tally {
                t.wrote(n as u64)?;
            }
        }
        o.flush().at(&out)?;
    }
    Ok(())
    })();
    if result.is_err() {
        if let Some(t) = &tally {
            t.refund();
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::NoProgress;

    #[test]
    fn parses_version_banner() {
        let t = "version: 1.1.0-dev (build 12971, commit b9fcf77a4)\nbuilt with Clang";
        assert_eq!(parse_version(t), Some(("b12971".into(), Some("b9fcf77a4".into()))));
        assert_eq!(parse_version("nothing here"), None);
    }

    #[test]
    fn backend_from_files_uses_file_evidence_not_the_folder_name() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(backend_of(d.path()), Backend::Cpu);
        // A CUDA 13 folder name does not make a CUDA 12 binary CUDA 13.
        let misleading = d.path().join("llama-b12971-bin-win-cuda-13.5-x64");
        std::fs::create_dir(&misleading).unwrap();
        std::fs::write(misleading.join("ggml-cuda.dll"), b"MZ\x00cublas64_12.dll\x00cudart64_12.dll\x00").unwrap();
        assert_eq!(backend_of(&misleading), Backend::Cuda12);
        // The binary's own runtime imports decide even when no runtime DLL sits beside it.
        // (The extra byte changes the size too, so the per-file detection cache cannot reuse the 12 answer.)
        std::fs::write(misleading.join("ggml-cuda.dll"), b"MZ\x00cublas64_13.dll\x00cudart64_13.dll\x00!").unwrap();
        assert_eq!(backend_of(&misleading), Backend::Cuda13);
        // Without readable binary evidence, actual runtime files decide.
        let runtime = d.path().join("cuda13.5");
        std::fs::create_dir(&runtime).unwrap();
        std::fs::write(runtime.join("ggml-cuda.dll"), b"inert").unwrap();
        std::fs::write(runtime.join("cudart64_12.dll"), b"x").unwrap();
        assert_eq!(backend_of(&runtime), Backend::Cuda12);
        std::fs::write(runtime.join("cublas64_13.dll"), b"x").unwrap();
        assert_eq!(backend_of(&runtime), Backend::Cuda13);
        let vulkan = d.path().join("vulkan");
        std::fs::create_dir(&vulkan).unwrap();
        std::fs::write(vulkan.join("ggml-vulkan.dll"), b"x").unwrap();
        assert_eq!(backend_of(&vulkan), Backend::Vulkan);
    }

    #[test]
    fn cuda_binary_reading_stops_at_the_first_major_found() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("cuda-first");
        std::fs::create_dir(&dir).unwrap();
        let mut bytes = vec![0u8; (1 << 20) + 128];
        let early = b"\x00cublas64_12.dll\x00";
        bytes[..early.len()].copy_from_slice(early);
        let late = b"\x00cublas64_13.dll\x00";
        let start = bytes.len() - late.len();
        bytes[start..].copy_from_slice(late);
        std::fs::write(dir.join("ggml-cuda.dll"), &bytes).unwrap();
        assert_eq!(backend_of(&dir), Backend::Cuda12, "CUDA 12 appears earlier in the binary, so scanning stops there");
    }

    #[test]
    fn import_records_the_cuda_version_found_in_the_files() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        // CUDA 13 build in a folder named with cuda13.5: the missing runtime DLLs no longer turn 13 into 12.
        let src13 = t.path().join("b13132-cuda13.5");
        std::fs::create_dir_all(&src13).unwrap();
        std::fs::write(src13.join(SERVER_EXE), b"exe").unwrap();
        std::fs::write(src13.join("ggml-cuda.dll"), b"MZ\x00cublas64_13.dll\x00cudart64_13.dll\x00").unwrap();
        let found13 = detect_static(&src13, "test").expect("a llama.cpp build");
        assert_eq!((found13.version.as_str(), found13.backend), ("b13132", Backend::Cuda13));
        let imported13 = import(&lib, &found13, &crate::adapter::NoProgress).unwrap();
        let saved13: serde_json::Value = serde_json::from_slice(&std::fs::read(imported13.root.join(ENGINE_JSON)).unwrap()).unwrap();
        assert_eq!(saved13["backend"], "cuda13");
        assert_eq!(imported13.root.file_name().unwrap(), "b13132-cuda13");
        assert_eq!(detect_static(&imported13.root, "library").unwrap().backend, Backend::Cuda13, "re-reading the library folder keeps CUDA 13");

        // CUDA 12 build whose folder name says 13.5 is recorded as CUDA 12.
        let src12 = t.path().join("llama-b13132-bin-win-cuda-13.5-x64");
        std::fs::create_dir_all(&src12).unwrap();
        std::fs::write(src12.join(SERVER_EXE), b"exe").unwrap();
        std::fs::write(src12.join("ggml-cuda.dll"), b"MZ\x00cublas64_12.dll\x00cudart64_12.dll\x00").unwrap();
        let found12 = detect_static(&src12, "test").expect("a llama.cpp build");
        assert_eq!(found12.backend, Backend::Cuda12);
        let imported12 = import(&lib, &found12, &crate::adapter::NoProgress).unwrap();
        let saved12: serde_json::Value = serde_json::from_slice(&std::fs::read(imported12.root.join(ENGINE_JSON)).unwrap()).unwrap();
        assert_eq!(saved12["backend"], "cuda12");
        assert_eq!(imported12.root.file_name().unwrap(), "b13132-cuda12");

        // A runtime DLL beside an unreadable binary is enough evidence too.
        let src_dll = t.path().join("llama-b12971-bin-win-cuda-13.5-x64");
        std::fs::create_dir_all(&src_dll).unwrap();
        std::fs::write(src_dll.join(SERVER_EXE), b"exe").unwrap();
        std::fs::write(src_dll.join("ggml-cuda.dll"), b"inert").unwrap();
        std::fs::write(src_dll.join("cudart64_13.dll"), b"dll").unwrap();
        assert_eq!(detect_static(&src_dll, "test").unwrap().backend, Backend::Cuda13);
    }

    fn fake_found(dir: &Path) -> FoundBuild {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(SERVER_EXE), b"exe").unwrap();
        std::fs::write(dir.join("ggml.dll"), b"dll").unwrap();
        FoundBuild {
            engine: EngineId::LlamaCpp,
            version: "b1".into(),
            backend: Backend::Cpu,
            root: dir.to_path_buf(),
            server_exe: dir.join(SERVER_EXE),
            commit: Some("abc".into()),
            origin: "test".into(),
            size_bytes: 6,
            components: Default::default(),
            recognition: None,
            missing: Vec::new(),
        }
    }

    #[test]
    fn import_hardlinks_and_leaves_source_untouched() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("proto");
        let found = fake_found(&src);
        let lib = Library::new(t.path().join("lib"));
        let b = import(&lib, &found, &crate::adapter::NoProgress).unwrap();
        assert_eq!(b.mode, InstallMode::Hardlinked);
        assert!(b.server_exe.is_file());
        assert_eq!(std::fs::read(b.root.join("ggml.dll")).unwrap(), b"dll");
        // the source folder still holds exactly its two files
        assert_eq!(std::fs::read_dir(&src).unwrap().count(), 2);
        // second import is a no-op that returns the same build
        let again = import(&lib, &found, &crate::adapter::NoProgress).unwrap();
        assert_eq!(again.root, b.root);
        assert_eq!(installed(&lib).len(), 1);
    }

    fn cpu_build() -> BuildRef {
        BuildRef { engine: EngineId::LlamaCpp, version: catalog::RELEASE.into(), backend: Backend::Cpu }
    }

    /// A llama.cpp archive under the name this platform's catalog pins: a zip on Windows, a tar.gz whose one top
    /// folder the unpacking strips on Linux. With `with_server` false it holds no server executable, which is what an
    /// install refuses.
    fn archive_bytes(file: &str, with_server: bool) -> Vec<u8> {
        if file.ends_with(".zip") {
            let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
            let o = zip::write::SimpleFileOptions::default();
            if with_server {
                w.start_file("llama-server.exe", o).unwrap();
                w.write_all(b"exe").unwrap();
            }
            w.start_file("ggml.dll", o).unwrap();
            w.write_all(b"dll").unwrap();
            w.finish().unwrap().into_inner()
        } else {
            let mut b = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast()));
            {
                let mut add = |name: &str, data: &[u8]| {
                    let mut h = tar::Header::new_gnu();
                    h.set_size(data.len() as u64);
                    h.set_mode(0o755);
                    h.set_cksum();
                    b.append_data(&mut h, name, data).unwrap();
                };
                if with_server {
                    add("llama-b12971/llama-server", b"exe");
                }
                add("llama-b12971/ggml-vulkan.so", b"so");
            }
            b.into_inner().unwrap().finish().unwrap()
        }
    }

    /// The real downloader does not fetch a pinned asset that is already in place and correct; this one insists that
    /// is what happened, so a test proves the install removes a *previous* attempt's archive.
    struct NoFetch;

    impl Downloader for NoFetch {
        fn download(&self, req: &DownloadRequest, _sink: &dyn Progress) -> Result<()> {
            assert!(req.dest.is_file(), "an earlier attempt left {} in place", req.dest.display());
            Ok(())
        }
    }

    /// Writes `bytes` where the real downloader would have put the verified file.
    struct Fetch(Vec<u8>);

    impl Downloader for Fetch {
        fn download(&self, req: &DownloadRequest, _sink: &dyn Progress) -> Result<()> {
            std::fs::write(&req.dest, &self.0).at(&req.dest)
        }
    }

    #[test]
    fn install_removes_an_earlier_attempts_archive_once_the_build_is_in_place() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let asset = &catalog::assets(Backend::Cpu)[0];
        std::fs::create_dir_all(lib.downloads_dir()).unwrap();
        std::fs::write(lib.downloads_dir().join(asset.file), archive_bytes(asset.file, true)).unwrap();
        let done = install(&lib, &NoFetch, &cpu_build(), &EngineMirrors::none(), &crate::adapter::NoProgress).unwrap();
        assert!(done.server_exe.is_file());
        assert!(!lib.downloads_dir().join(asset.file).exists(), "the archive is gone once the build it unpacks is installed");
    }

    #[test]
    fn a_failed_install_keeps_its_archive_for_the_retry() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let asset = &catalog::assets(Backend::Cpu)[0];
        std::fs::create_dir_all(lib.downloads_dir()).unwrap();
        let e = install(&lib, &Fetch(archive_bytes(asset.file, false)), &cpu_build(), &EngineMirrors::none(), &crate::adapter::NoProgress).unwrap_err();
        assert!(matches!(e, Error::Archive { .. }), "{e}");
        assert!(lib.downloads_dir().join(asset.file).is_file(), "a failed install keeps its archive: the retry unpacks it again instead of downloading it");
    }

    #[test]
    fn an_install_of_a_build_already_in_place_removes_a_leftover_archive() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let asset = &catalog::assets(Backend::Cpu)[0];
        std::fs::create_dir_all(lib.downloads_dir()).unwrap();
        std::fs::write(lib.downloads_dir().join(asset.file), archive_bytes(asset.file, true)).unwrap();
        let done = install(&lib, &NoFetch, &cpu_build(), &EngineMirrors::none(), &crate::adapter::NoProgress).unwrap();
        // an attempt that failed after the switch left its archive behind; the retry finds the build and succeeds
        std::fs::write(lib.downloads_dir().join(asset.file), archive_bytes(asset.file, true)).unwrap();
        let again = install(&lib, &NoFetch, &cpu_build(), &EngineMirrors::none(), &crate::adapter::NoProgress).unwrap();
        assert_eq!(again.root, done.root);
        assert!(!lib.downloads_dir().join(asset.file).exists(), "a retry that finds the build in place removes the leftover archive too");
    }

    #[test]
    fn unzip_rejects_path_traversal() {
        let t = tempfile::tempdir().unwrap();
        let zp = t.path().join("a.zip");
        {
            let mut w = zip::ZipWriter::new(File::create(&zp).unwrap());
            let o = zip::write::SimpleFileOptions::default();
            w.start_file("../evil.txt", o).unwrap();
            w.write_all(b"x").unwrap();
            w.finish().unwrap();
        }
        let dest = t.path().join("out");
        std::fs::create_dir_all(&dest).unwrap();
        assert!(matches!(unzip(&zp, &dest, None), Err(Error::Archive { .. })));
        assert!(!t.path().join("evil.txt").exists());
    }

    #[test]
    fn unzip_extracts_flat_files() {
        let t = tempfile::tempdir().unwrap();
        let zp = t.path().join("a.zip");
        {
            let mut w = zip::ZipWriter::new(File::create(&zp).unwrap());
            let o = zip::write::SimpleFileOptions::default();
            w.start_file("llama-server.exe", o).unwrap();
            w.write_all(b"x").unwrap();
            w.finish().unwrap();
        }
        let dest = t.path().join("out");
        std::fs::create_dir_all(&dest).unwrap();
        unzip(&zp, &dest, None).unwrap();
        assert!(dest.join("llama-server.exe").is_file());
    }

    #[test]
    fn unzip_asks_the_disk_budget_first_and_counts_what_it_writes() {
        let t = tempfile::tempdir().unwrap();
        let zp = t.path().join("a.zip");
        {
            let mut w = zip::ZipWriter::new(File::create(&zp).unwrap());
            let o = zip::write::SimpleFileOptions::default();
            w.start_file("llama-server.exe", o).unwrap();
            w.write_all(&[9u8; 2000]).unwrap();
            w.finish().unwrap();
        }
        let dest = t.path().join("out");
        std::fs::create_dir_all(&dest).unwrap();
        let small = plinth_runtime::budget::Budget::new(t.path(), 1000);
        let e = unzip(&zp, &dest, Some(&small)).unwrap_err();
        assert!(e.to_string().contains("Disk budget"), "{e}");
        assert!(!dest.join("llama-server.exe").exists());
        assert_eq!(small.used().unwrap(), 0);

        let big = plinth_runtime::budget::Budget::new(t.path(), 5000);
        unzip(&zp, &dest, Some(&big)).unwrap();
        assert_eq!(big.used().unwrap(), 2000);
    }

    // ---- the first install goes through the mirrors --------------------------------------------

    /// Records the URLs each download was offered, and never delivers a file.
    struct Recorder(std::sync::Mutex<Vec<Vec<String>>>);

    impl Downloader for Recorder {
        fn download(&self, req: &DownloadRequest, _sink: &dyn Progress) -> Result<()> {
            self.0.lock().unwrap().push(req.urls.clone());
            Err(Error::Download { url: req.urls[0].clone(), reason: "the test serves no bytes".into() })
        }
    }

    /// The first install of the pinned llama.cpp build used to offer `vec![a.url()]` — GitHub direct, no mirror, a P0 gap
    /// for a mainland network. Every file of it now offers every mirror first and the official address last, and the
    /// failure names the file and the sources it tried.
    #[test]
    fn the_first_install_offers_every_mirror_before_the_official_address() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let rec = Recorder(Default::default());
        let mirrors = EngineMirrors::new(["https://m1.example/", "https://m2.example"]);
        let build = BuildRef { engine: EngineId::LlamaCpp, version: catalog::RELEASE.into(), backend: Backend::Cuda13 };
        let e = install(&lib, &rec, &build, &mirrors, &NoProgress).unwrap_err();
        let asked = rec.0.lock().unwrap().clone();
        let pinned = catalog::assets(Backend::Cuda13);
        // the first file is the one whose failure ends the install; it is offered every mirror, then the official address
        assert_eq!(asked.len(), 1);
        let urls = &asked[0];
        assert_eq!(urls.len(), 3, "{urls:?}");
        assert_eq!(urls[0], format!("https://m1.example/{}", pinned[0].url()));
        assert_eq!(urls[1], format!("https://m2.example/{}", pinned[0].url()));
        assert_eq!(urls[2], pinned[0].url(), "the official address is always tried last");
        let message = e.to_string();
        assert!(message.contains(&pinned[0].file), "the message names the file: {message}");
        assert!(message.contains("could not be fetched"), "{message}");
        // nothing was left behind as an installed build
        assert!(installed_from(&lib.build_dir(EngineId::LlamaCpp, &build.dir_name())).is_none());
        // with no mirror the official address is the only one asked
        let rec = Recorder(Default::default());
        let _ = install(&lib, &rec, &build, &EngineMirrors::none(), &NoProgress);
        assert!(rec.0.lock().unwrap()[0].iter().all(|u| *u == pinned[0].url()));
    }
}