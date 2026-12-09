//! Loading NVIDIA's NVML library — and nothing else — by its full path from the folders the driver installs it in.
//!
//! `nvml.dll` must never be loaded by its bare name, and never from a relative path: Windows then searches the *application's* folder
//! before the system folders (and the *current directory* too, on a process whose DLL search is not restricted), so a file named
//! `nvml.dll` that anyone able to write there has left behind would run code inside Plinth. A preview (`plinth run --dry-run`) reads the
//! card through NVML and must start no program at all, so it must not be the way such a library gets in either.
//!
//! Only the driver's own places are used, each a full path of a file that exists: `%SystemRoot%\System32\nvml.dll` (where current drivers
//! install it), the folder the driver's registration names (`HKLM\SOFTWARE\NVIDIA Corporation\Global\NVSMI`, the `NVML` or `InstallDir`
//! value), then the tools folder older drivers use, under the program folder Windows itself names (`SHGetKnownFolderPath`, asking for
//! `FOLDERID_ProgramFilesX64` and then `FOLDERID_ProgramFiles`). No path here is ever taken from an environment variable: `ProgramW6432` and
//! `ProgramFiles` are whatever the process was started with, so a process whose environment was altered there must not be able to move this
//! load. When Windows cannot name the program folder, that place is not tried at all. The library is also loaded here with the loader's
//! search limited to its own folder and the system folder, so its *dependencies* cannot come from the application folder or the current
//! directory either; the wrapper then opens the same full path, which the loader answers from the module already in the process. When none of
//! the places has the library, the caller takes its "unknown" path.
//!
//! Do not call `nvml_wrapper::Nvml::init()` (it loads the bare name) or `LoadLibraryExW` with a path that is not absolute: both go through
//! the search order this module exists to avoid.
//!
//! On Unix there is no `windows-sys` loader path: the NVML shared library (`libnvidia-ml.so.1`) lives in the driver
//! folders the loader itself knows (`/usr/lib`, `/usr/lib/x86_64-linux-gnu`, ...), so [`open`] returns `None` and the
//! caller falls back to `nvidia-smi`, exactly as it does when no driver is installed. Loading `libnvidia-ml.so` by a
//! full path from those folders is P1 (it needs the same "driver's own folder only" candidate list for Unix).

#[cfg(windows)]
use std::path::{Path, PathBuf};

#[cfg(windows)]
use windows_sys::Win32::Foundation::FreeLibrary;
#[cfg(windows)]
use windows_sys::Win32::System::Com::CoTaskMemFree;
#[cfg(windows)]
use windows_sys::Win32::System::LibraryLoader::{LoadLibraryExW, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32};
#[cfg(windows)]
use windows_sys::Win32::System::SystemInformation::GetWindowsDirectoryW;
#[cfg(windows)]
use windows_sys::Win32::UI::Shell::{FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX64, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
#[cfg(windows)]
use windows_sys::core::GUID;

/// The library's name on Windows. The only name this module ever builds a path with.
#[cfg(windows)]
const NVML: &str = "nvml.dll";

/// The registry key the driver's installer fills in.
#[cfg(windows)]
const NVSMI_KEY: &str = r"SOFTWARE\NVIDIA Corporation\Global\NVSMI";

/// The full paths `nvml.dll` may be at on this PC, in the order they are tried: only places the NVIDIA driver installs it in, and only
/// files that are there. Empty when this PC has no NVIDIA driver. Never the application's folder and never the current directory, and
/// never a relative path (see the module comment).
#[cfg(not(windows))]
pub fn library_paths() -> Vec<std::path::PathBuf> {
    Vec::new()
}

/// This platform's NVML library name: `libnvidia-ml.so.1` on Unix, `nvml.dll` on Windows.
#[cfg(not(windows))]
pub const NVML_NAME: &str = "libnvidia-ml.so.1";
#[cfg(windows)]
pub const NVML_NAME: &str = "nvml.dll";

#[cfg(not(windows))]
pub fn open() -> Option<()> {
    // The Unix driver library lives in the loader's own folders; loading it by full path from there is P1. Until
    // then every caller takes its `nvidia-smi` fallback, which is the same "unknown" path a missing driver takes.
    // The return type names no wrapper crate: `nvml-wrapper` is a Windows-only dependency for P0, so this stub
    // cannot carry its `Nvml` handle. Callers gate their NVML use on Windows and never reach here on Unix.
    None
}

#[cfg(windows)]
pub fn library_paths() -> Vec<PathBuf> {
    library_paths_from(windows_dir(), registered(), known_folder)
}

/// [`library_paths`] with every source passed in, so a test can see what is left when one of them answers nothing.
#[cfg(windows)]
fn library_paths_from(windows: Option<PathBuf>, registered: Vec<PathBuf>, known: impl Fn(&GUID) -> Option<PathBuf>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut push = |p: PathBuf| {
        // a full path of a file that is there; a relative path is never taken, whatever the driver's registration says
        if !p.is_absolute() || !p.is_file() {
            return;
        }
        let p = resolved(&p).unwrap_or(p);
        if !out.contains(&p) {
            out.push(p);
        }
    };
    // 1. the system folder, where current drivers install it (the copy `nvidia-smi` itself uses)
    if let Some(win) = windows {
        push(win.join("System32").join(NVML));
    }
    // 2. what the driver's own registration names, either the library itself or the folder it is in
    for p in registered {
        push(p);
    }
    // 3. the tools folder older drivers use, under the program folder Windows itself names
    if let Some(pf) = program_files(known) {
        push(pf.join("NVIDIA Corporation").join("NVSMI").join(NVML));
    }
    out
}

/// NVML from the first of [`library_paths`] that answers, with the full path it was read from; `None` when this PC has no NVIDIA driver or
/// its library does not initialise. Nothing is started, and no library is loaded from the application's folder or the current directory.
#[cfg(windows)]
pub fn open() -> Option<(nvml_wrapper::Nvml, PathBuf)> {
    open_in(library_paths())
}

#[cfg(windows)]
fn open_in(paths: impl IntoIterator<Item = PathBuf>) -> Option<(nvml_wrapper::Nvml, PathBuf)> {
    for path in paths {
        if let Some(nvml) = open_at(&path) {
            return Some((nvml, path));
        }
    }
    None
}

/// [`open`] for one path: loaded here with the loader's search restricted, then handed to the wrapper.
#[cfg(windows)]
fn open_at(path: &Path) -> Option<nvml_wrapper::Nvml> {
    // Load it here first, so its own dependencies are looked for in the library's folder and in the system folder only. A plain
    // `LoadLibraryExW(full_path, 0)` (what the wrapper does when it is given the path) would resolve the dependencies through the
    // standard search order, the application folder and the current directory included.
    let wide = wide(path.as_os_str());
    // SAFETY: `wide` is a null-terminated UTF-16 path of a file that exists; the flags need an absolute path, which `library_paths`
    // guarantees. Nothing is called on the module here.
    let handle = unsafe { LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32) };
    if handle.is_null() {
        return None;
    }
    // The wrapper asks the loader for the same full path: the module is in the process already, so the loader returns it (a reference,
    // no second load, no second initialisation) and no search happens.
    let loaded = nvml_wrapper::Nvml::builder().lib_path(path.as_os_str()).init().ok();
    // SAFETY: the handle was returned by `LoadLibraryExW` above and is released exactly once. On success the wrapper's own reference
    // keeps the module loaded.
    unsafe { FreeLibrary(handle) };
    loaded
}

#[cfg(windows)]
fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    s.encode_wide().chain(Some(0)).collect()
}

/// The same path with everything a path may hold resolved (`..`, a junction), without the `\\?\` prefix so that it reads as a normal path.
/// `None` when it cannot be resolved.
#[cfg(windows)]
fn resolved(p: &Path) -> Option<PathBuf> {
    let c = std::fs::canonicalize(p).ok()?;
    let s = c.to_string_lossy();
    // `canonicalize` answers `\\?\C:\...`; the prefix is dropped so the path reads as the one a person would type. A `\\?\UNC\...` path is
    // kept as it is: without the prefix it would no longer be a path.
    let plain = s.strip_prefix(r"\\?\").filter(|rest| rest.as_bytes().get(1) == Some(&b':')).map(PathBuf::from);
    Some(plain.unwrap_or(c))
}

/// The Windows folder, from the API (not from an environment variable anyone could set for the process).
#[cfg(windows)]
fn windows_dir() -> Option<PathBuf> {
    let mut buf = vec![0u16; 260];
    loop {
        // SAFETY: `buf` is writable for its whole length and the size passed with it.
        let n = unsafe { GetWindowsDirectoryW(buf.as_mut_ptr(), buf.len() as u32) };
        if n == 0 {
            return None;
        }
        if (n as usize) < buf.len() {
            buf.truncate(n as usize);
            return Some(PathBuf::from(String::from_utf16_lossy(&buf)));
        }
        buf.resize(n as usize + 1, 0);
    }
}

/// The program folder older drivers keep their tools under (`<ProgramFiles>\NVIDIA Corporation\NVSMI`), from the shell's known-folder API:
/// Windows reads it from its own registry and profile, so nothing in this process's environment can move it. `None` when Windows cannot name
/// it, and then that place is not tried at all: a folder that cannot be confirmed is not a place to load a library from.
#[cfg(windows)]
fn program_files(known: impl Fn(&GUID) -> Option<PathBuf>) -> Option<PathBuf> {
    // the 64-bit folder first: a 32-bit process asking for `FOLDERID_ProgramFiles` would be handed the x86 folder, where a 64-bit driver is
    // not installed; a full path is still required whatever the API answers
    [FOLDERID_ProgramFilesX64, FOLDERID_ProgramFiles].iter().find_map(|id| known(id)).filter(|p| p.is_absolute())
}

/// One of the shell's known folders, by its `FOLDERID_*` id, as `SHGetKnownFolderPath` gives it: never a value from an environment variable.
/// `None` when the call fails.
#[cfg(windows)]
pub(crate) fn known_folder(id: &GUID) -> Option<PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    let mut raw: *mut u16 = std::ptr::null_mut();
    // SAFETY: `raw` is written by the call and nothing else is passed to it: a null token asks for the calling user's folders, and the default
    // flag asks for the verified path. On success `raw` is a null-terminated string allocated with `CoTaskMemAlloc`, which is copied below and
    // then freed exactly once with the allocator the shell used.
    let hr = unsafe { SHGetKnownFolderPath(id, KF_FLAG_DEFAULT as u32, std::ptr::null_mut(), &mut raw) };
    if hr < 0 || raw.is_null() {
        return None;
    }
    // SAFETY: the call succeeded, so `raw` points at a null-terminated string this process owns and nothing else refers to; the length is
    // read up to that null, the string is copied into an `OsString`, and only then is the buffer released.
    let dir = unsafe {
        let mut len = 0;
        while *raw.add(len) != 0 {
            len += 1;
        }
        let dir = OsString::from_wide(std::slice::from_raw_parts(raw, len));
        CoTaskMemFree(raw.cast());
        dir
    };
    Some(PathBuf::from(dir))
}

/// The paths the driver's registration names: the `NVML` value (the library itself, or the folder it is in) and `InstallDir`.
#[cfg(windows)]
fn registered() -> Vec<PathBuf> {
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ};
    use winreg::RegKey;
    let mut out = Vec::new();
    let Ok(key) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(NVSMI_KEY, KEY_READ) else { return out };
    for name in ["NVML", "InstallDir"] {
        let Ok(value) = key.get_value::<String, _>(name) else { continue };
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        let p = PathBuf::from(value);
        let is_library = p.extension().is_some_and(|e| e.eq_ignore_ascii_case("dll"));
        out.push(if is_library { p } else { p.join(NVML) });
    }
    out
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::ffi::{OsStr, OsString};
    use std::sync::Mutex;

    /// Tests that change the process environment run one at a time (as `plinth-runtime`'s hardware tests do it), so a folder a variable
    /// names for one test cannot leak into another.
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    /// A folder shaped like an old driver's tools folder under `root`, holding a file named `nvml.dll` that is not one. Returns the fake
    /// library's path.
    fn fake_old_driver(root: &Path) -> PathBuf {
        let nvsmi = root.join("NVIDIA Corporation").join("NVSMI");
        std::fs::create_dir_all(&nvsmi).expect("the fake driver's tools folder");
        let fake = nvsmi.join(NVML);
        std::fs::write(&fake, b"not a library").expect("the fake library");
        fake
    }

    /// Sets an environment variable for the rest of the scope and puts the previous value (or its absence) back when dropped, so an
    /// assertion that fails still leaves the process as it was.
    struct EnvVar {
        name: &'static str,
        old: Option<OsString>,
    }

    impl EnvVar {
        fn set(name: &'static str, value: &OsStr) -> Self {
            let old = std::env::var_os(name);
            std::env::set_var(name, value);
            Self { name, old }
        }
    }

    impl Drop for EnvVar {
        fn drop(&mut self) {
            match self.old.take() {
                Some(old) => std::env::set_var(self.name, old),
                None => std::env::remove_var(self.name),
            }
        }
    }

    /// The rule of the module, checked without a card: every candidate is a full path of a file named `nvml.dll`, and the two places the
    /// loader would search first — the application's folder and the current directory — are never among them.
    #[test]
    fn only_full_paths_of_the_drivers_own_folders_are_candidates() {
        let paths = library_paths();
        let exe_dir = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf));
        let cwd = std::env::current_dir().ok();
        for p in &paths {
            assert!(p.is_absolute(), "a relative path would be searched for: {}", p.display());
            assert_eq!(p.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()), Some(NVML.to_string()), "{}", p.display());
            assert!(p.is_file(), "only a library that is there is a candidate: {}", p.display());
            assert!(!exe_dir.as_ref().is_some_and(|d| p.starts_with(d)), "the application's folder is never a candidate: {}", p.display());
            assert!(!cwd.as_ref().is_some_and(|d| p.starts_with(d)), "the current directory is never a candidate: {}", p.display());
        }
    }

    /// The load itself refuses a bare name, so no caller can turn this module back into a search: `LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR` needs a
    /// full path, and without it the flag combination is refused rather than resolved through the application's folder.
    #[test]
    fn a_bare_name_is_never_loaded() {
        assert!(open_at(Path::new(NVML)).is_none(), "a bare name would be searched for; it is refused here");
    }

    /// The old driver's folder is the one Windows names, not one an environment variable names: `ProgramW6432` and `ProgramFiles` are set to
    /// a temporary folder holding a fake `nvml.dll`, and nothing in it becomes a candidate — so nothing in it is ever loaded.
    #[test]
    fn a_driver_folder_named_by_the_environment_is_never_a_candidate() {
        let _env = ENV_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let tag = format!("plinth-nvml-env-{}", std::process::id());
        let root = tempfile::Builder::new().prefix(&tag).tempdir().expect("a temporary folder for the fake driver");
        let fake = fake_old_driver(root.path());
        let _restore = [EnvVar::set("ProgramW6432", root.path().as_os_str()), EnvVar::set("ProgramFiles", root.path().as_os_str())];
        let paths = library_paths();
        assert!(fake.is_file(), "the fake library is there: {}", fake.display());
        assert!(
            !paths.iter().any(|p| p.to_string_lossy().contains(&tag)),
            "a folder an environment variable named is never a candidate, and so is never loaded: {:?}",
            paths
        );
    }

    /// The program folder the old drivers' tools folder sits under comes from Windows' own known-folder API: a real, absolute directory,
    /// answered for both of the ids this module asks for without reading the environment.
    #[test]
    fn the_program_folder_is_a_known_folder_windows_answers() {
        for id in [FOLDERID_ProgramFilesX64, FOLDERID_ProgramFiles] {
            if let Some(dir) = known_folder(&id) {
                assert!(dir.is_absolute(), "a known folder is a full path: {}", dir.display());
                assert!(dir.is_dir(), "a known folder is a directory that is there: {}", dir.display());
            }
        }
        let program_files = program_files(known_folder).expect("every Windows PC names its program folder");
        assert!(program_files.is_absolute() && program_files.is_dir(), "{}", program_files.display());
    }

    /// The old drivers' folder is only used when Windows names the program folder: with the call failing, that place contributes nothing
    /// (the driver then stays `unknown` unless another place answers), and with the call answering, the folder under it is a candidate.
    #[test]
    fn a_program_folder_windows_cannot_name_leaves_the_old_driver_out() {
        let tag = format!("plinth-nvml-known-{}", std::process::id());
        let root = tempfile::Builder::new().prefix(&tag).tempdir().expect("a temporary folder for the fake driver");
        let fake = fake_old_driver(root.path());
        // Windows naming the folder the driver's tools are in makes its `nvml.dll` a candidate, at the resolved full path
        let named = library_paths_from(None, Vec::new(), |_| Some(root.path().to_path_buf()));
        let expected = resolved(&fake).expect("the fake library resolves");
        assert!(named.contains(&expected), "{:?} should hold {}", named, expected.display());
        // a failed lookup answers no folder at all: it is not replaced by one the environment names, and nothing under it is tried
        assert!(program_files(|_| None).is_none(), "a failed known-folder lookup names no program folder");
        let unnamed = library_paths_from(None, Vec::new(), |_| None);
        assert!(!unnamed.iter().any(|p| p.to_string_lossy().contains(&tag)), "a folder Windows did not name is never a candidate: {:?}", unnamed);
        // nothing confirmed anywhere leaves no candidate to try, which is exactly the `None` the caller reads as "unknown"
        assert!(unnamed.is_empty(), "{:?}", unnamed);
        assert!(open_in(unnamed).is_none(), "a driver that cannot be confirmed is unknown, and no library is loaded");
    }
}

#[cfg(all(test, not(windows)))]
mod unix_tests {
    use super::*;

    /// P0 on Unix: no candidate is ever returned and nothing is loaded, so every caller takes its
    /// `nvidia-smi` fallback exactly as it does when no driver is installed.
    #[test]
    fn no_library_is_a_candidate_on_unix_yet() {
        assert!(library_paths().is_empty());
        assert!(open().is_none());
        assert_eq!(NVML_NAME, "libnvidia-ml.so.1");
    }
}
