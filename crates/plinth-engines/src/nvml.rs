//! Loading NVIDIA's NVML library — and nothing else — by its full path from the folders the driver installs it in.
//!
//! `nvml.dll` must never be loaded by its bare name, and never from a relative path: Windows then searches the *application's* folder
//! before the system folders (and the *current directory* too, on a process whose DLL search is not restricted), so a file named
//! `nvml.dll` that anyone able to write there has left behind would run code inside Plinth. A preview (`plinth run --dry-run`) reads the
//! card through NVML and must start no program at all, so it must not be the way such a library gets in either.
//!
//! Only the driver's own places are used, each a full path of a file that exists: `%SystemRoot%\System32\nvml.dll` (where current drivers
//! install it), the folder the driver's registration names (`HKLM\SOFTWARE\NVIDIA Corporation\Global\NVSMI`, the `NVML` or `InstallDir`
//! value), then the tools folder older drivers use (`%ProgramW6432%\NVIDIA Corporation\NVSMI\nvml.dll`). The library is also loaded here
//! with the loader's search limited to its own folder and the system folder, so its *dependencies* cannot come from the application folder
//! or the current directory either; the wrapper then opens the same full path, which the loader answers from the module already in the
//! process. When none of the places has the library, the caller takes its "unknown" path.
//!
//! Do not call `nvml_wrapper::Nvml::init()` (it loads the bare name) or `LoadLibraryExW` with a path that is not absolute: both go through
//! the search order this module exists to avoid.

use std::path::{Path, PathBuf};

use windows_sys::Win32::Foundation::FreeLibrary;
use windows_sys::Win32::System::LibraryLoader::{LoadLibraryExW, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32};
use windows_sys::Win32::System::SystemInformation::GetWindowsDirectoryW;

/// The library's name. The only name this module ever builds a path with.
const NVML: &str = "nvml.dll";

/// The registry key the driver's installer fills in.
const NVSMI_KEY: &str = r"SOFTWARE\NVIDIA Corporation\Global\NVSMI";

/// The full paths `nvml.dll` may be at on this PC, in the order they are tried: only places the NVIDIA driver installs it in, and only
/// files that are there. Empty when this PC has no NVIDIA driver. Never the application's folder and never the current directory, and
/// never a relative path (see the module comment).
pub fn library_paths() -> Vec<PathBuf> {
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
    if let Some(win) = windows_dir() {
        push(win.join("System32").join(NVML));
    }
    // 2. what the driver's own registration names, either the library itself or the folder it is in
    for p in registered() {
        push(p);
    }
    // 3. the tools folder older drivers use
    if let Some(pf) = program_files() {
        push(pf.join("NVIDIA Corporation").join("NVSMI").join(NVML));
    }
    out
}

/// NVML from the first of [`library_paths`] that answers, with the full path it was read from; `None` when this PC has no NVIDIA driver or
/// its library does not initialise. Nothing is started, and no library is loaded from the application's folder or the current directory.
pub fn open() -> Option<(nvml_wrapper::Nvml, PathBuf)> {
    for path in library_paths() {
        if let Some(nvml) = open_at(&path) {
            return Some((nvml, path));
        }
    }
    None
}

/// [`open`] for one path: loaded here with the loader's search restricted, then handed to the wrapper.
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

fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    s.encode_wide().chain(Some(0)).collect()
}

/// The same path with everything a path may hold resolved (`..`, a junction), without the `\\?\` prefix so that it reads as a normal path.
/// `None` when it cannot be resolved.
fn resolved(p: &Path) -> Option<PathBuf> {
    let c = std::fs::canonicalize(p).ok()?;
    let s = c.to_string_lossy();
    // `canonicalize` answers `\\?\C:\...`; the prefix is dropped so the path reads as the one a person would type. A `\\?\UNC\...` path is
    // kept as it is: without the prefix it would no longer be a path.
    let plain = s.strip_prefix(r"\\?\").filter(|rest| rest.as_bytes().get(1) == Some(&b':')).map(PathBuf::from);
    Some(plain.unwrap_or(c))
}

/// The Windows folder, from the API (not from an environment variable anyone could set for the process).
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

/// The 64-bit program folder: where the driver keeps its tools on installs that ship `nvml.dll` next to `nvidia-smi.exe`.
fn program_files() -> Option<PathBuf> {
    std::env::var_os("ProgramW6432").or_else(|| std::env::var_os("ProgramFiles")).map(PathBuf::from).filter(|p| p.is_absolute())
}

/// The paths the driver's registration names: the `NVML` value (the library itself, or the folder it is in) and `InstallDir`.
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
