//! The host platform Plinth runs on, and the file-name spelling it uses.
//!
//! Engine packages name their executables differently per platform (Windows `strata-q4-lite.exe`,
//! Linux `strata-q4-lite`), and shared libraries differ the same way (DLLs on Windows, `.so` on
//! Linux). Everything that finds, installs or starts an engine goes through these helpers instead
//! of writing `.exe` down, so the Windows catalogs and the Linux catalogs stay one code path each.

/// The platform this process was built for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostPlatform {
    Windows,
    /// Linux x86_64 (the P1 target). Other Unixes share the spelling but no catalog offers them packages.
    Linux,
    Other,
}

impl HostPlatform {
    pub fn host() -> Self {
        if cfg!(windows) {
            HostPlatform::Windows
        } else if cfg!(target_os = "linux") {
            HostPlatform::Linux
        } else {
            HostPlatform::Other
        }
    }

    pub fn is_windows(self) -> bool {
        self == HostPlatform::Windows
    }

    pub fn is_linux(self) -> bool {
        self == HostPlatform::Linux
    }

    /// The word the package names use for this platform (`windows`, `linux`).
    pub fn word(self) -> &'static str {
        match self {
            HostPlatform::Windows => "windows",
            HostPlatform::Linux => "linux",
            HostPlatform::Other => "other",
        }
    }
}

/// The executable file name for `stem` on this platform: `llama-server.exe` on Windows,
/// `llama-server` elsewhere.
pub fn exe_file(stem: &str) -> String {
    if cfg!(windows) {
        format!("{stem}.exe")
    } else {
        stem.to_string()
    }
}

/// `stem` with this platform's executable suffix when it already carries the other platform's
/// spelling: accepts both `strata-poly` and `strata-poly.exe` as inputs, answers this platform's.
pub fn exe_spelling(name: &str) -> String {
    let stem = name.strip_suffix(".exe").unwrap_or(name);
    exe_file(stem)
}

/// The shared-library file name for a library stem on this platform (`ggml-cuda.dll` on Windows,
/// `libggml-cuda.so` on Linux).
pub fn lib_file(stem: &str) -> String {
    if cfg!(windows) {
        format!("{stem}.dll")
    } else {
        format!("lib{}.so", stem.strip_prefix("lib").unwrap_or(stem))
    }
}

/// The environment variable that tells the dynamic loader where an engine's own libraries are:
/// `PATH` on Windows, `LD_LIBRARY_PATH` on Linux.
pub fn lib_path_var() -> &'static str {
    if cfg!(windows) { "PATH" } else { "LD_LIBRARY_PATH" }
}

/// Joins library directories into the value of [`lib_path_var`], ahead of whatever the variable
/// already holds in this process (an existing value is kept, after the new entries).
pub fn join_lib_path(dirs: &[std::path::PathBuf]) -> String {
    let mut all: Vec<std::path::PathBuf> = dirs.to_vec();
    if let Some(have) = std::env::var_os(lib_path_var()) {
        all.extend(std::env::split_paths(&have));
    }
    std::env::join_paths(all).map_or_else(|_| String::new(), |v| v.to_string_lossy().into_owned())
}

/// The loader search value for one child: the trusted `dirs` first, then the inherited entries.
/// Empty entries are omitted rather than becoming an implicit current-directory search, and the
/// value is returned for the child's environment only (this process's environment is untouched).
pub fn child_loader_path(
    dirs: &[std::path::PathBuf],
    inherited: Option<&std::ffi::OsStr>,
) -> Option<String> {
    let mut all: Vec<std::path::PathBuf> = dirs
        .iter()
        .filter(|dir| !dir.as_os_str().is_empty())
        .cloned()
        .collect();
    if let Some(have) = inherited {
        all.extend(
            std::env::split_paths(have).filter(|dir| !dir.as_os_str().is_empty()),
        );
    }
    if all.is_empty() {
        return None;
    }
    std::env::join_paths(all)
        .ok()
        .map(|value| value.to_string_lossy().into_owned())
}

/// The separator between paths in [`lib_path_var`]'s value.
pub fn path_sep() -> char {
    if cfg!(windows) { ';' } else { ':' }
}

/// Makes `file` executable for its owner on Unix (a no-op on Windows, where the suffix decides).
/// Freshly unpacked Linux engines and the bundled interpreter must carry the bit or exec fails.
pub fn make_executable(file: &std::path::Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(mut m) = std::fs::metadata(file).map(|m| m.permissions()) {
            let mode = m.mode();
            if mode & 0o100 == 0 {
                m.set_mode(mode | 0o700);
                let _ = std::fs::set_permissions(file, m);
            }
        }
    }
    #[cfg(not(unix))]
    let _ = file;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exe_spelling_matches_this_platform() {
        let want = if cfg!(windows) { "tool.exe" } else { "tool" };
        assert_eq!(exe_file("tool"), want);
        assert_eq!(exe_spelling("tool.exe"), want);
        assert_eq!(exe_spelling("tool"), want);
    }

    #[test]
    fn lib_path_var_is_the_platform_loader_variable() {
        assert_eq!(lib_path_var(), if cfg!(windows) { "PATH" } else { "LD_LIBRARY_PATH" });
        assert_eq!(path_sep(), if cfg!(windows) { ';' } else { ':' });
    }

    #[test]
    fn child_loader_path_prepends_trusted_dirs_and_drops_empty_entries() {
        let bin = std::path::PathBuf::from("/opt/build with space");
        let sep = path_sep();
        let inherited = std::ffi::OsString::from(format!("/opt/old{sep}{sep}/opt/second path{sep}"));
        let got = child_loader_path(&[bin.clone()], Some(&inherited)).unwrap();
        let expected = std::env::join_paths([
            bin,
            std::path::PathBuf::from("/opt/old"),
            std::path::PathBuf::from("/opt/second path"),
        ])
        .unwrap()
        .to_string_lossy()
        .into_owned();
        assert_eq!(got, expected);
        assert!(got.split(sep).all(|entry| !entry.is_empty()), "empty loader segment: {got:?}");
    }

    #[test]
    fn child_loader_path_keeps_unset_and_empty_inheritance_to_the_trusted_dir_only() {
        let bin = std::path::PathBuf::from("/opt/build with space");
        let expected = std::env::join_paths([bin.clone()]).unwrap().to_string_lossy().into_owned();
        assert_eq!(child_loader_path(&[bin], None).unwrap(), expected);
        assert_eq!(child_loader_path(&[std::path::PathBuf::from("/opt/build with space")], Some(std::ffi::OsStr::new(""))).unwrap(), expected);
        assert!(!expected.contains(path_sep()));
        assert!(!expected.split(path_sep()).any(|entry| entry.is_empty() || entry == "."));
        assert_eq!(child_loader_path(&[std::path::PathBuf::new()], None), None);
    }
}
