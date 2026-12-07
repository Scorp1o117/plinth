//! The command line that ships with the app: where `plinth.exe` is, and the "Add plinth to my PATH" switch.
//!
//! The setup puts `plinth.exe` next to `plinth-desktop.exe` in the per-user install folder. The switch edits only the
//! user's PATH (`HKCU\Environment`, `Path`, keeping its registry type) and tells running programs with `WM_SETTINGCHANGE`.
//! It is off by default and never touches the machine PATH. What the app added is recorded in
//! `HKCU\Software\SC117\Plinth\CliPathEntry`; the uninstaller runs `plinth-desktop.exe --remove-cli-path`, which removes that entry
//! and the record (an update keeps both). The app and the command line share one data folder and one `settings.json`
//! (`plinth_runtime::settings::data_dir`), so nothing about them is stored here.

use super::errors::err;
use plinth_core::msg::Code;
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// Where the installer records the folder the app put on the user's PATH (the uninstaller reads it through `--remove-cli-path`).
const RECORD_KEY: &str = r"Software\SC117\Plinth";
const RECORD_VALUE: &str = "CliPathEntry";
const CLI_FILE: &str = "plinth.exe";

/// The folder the running app lives in (and where the setup put `plinth.exe`).
fn app_dir() -> Option<PathBuf> {
    std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf))
}

/// `plinth.exe` next to the app, when it is there.
pub fn cli_exe() -> Option<PathBuf> {
    app_dir().map(|d| d.join(CLI_FILE)).filter(|p| p.is_file())
}

// ---- PATH text: pure, tested ----------------------------------------------------------------------------------------

fn norm(s: &str) -> String {
    s.trim().trim_matches('"').replace('/', "\\").trim_end_matches('\\').to_lowercase()
}

/// Whether `dir` is one of the `;`-separated entries of `path` (case, quotes and a trailing backslash do not matter).
pub(crate) fn path_contains(path: &str, dir: &str) -> bool {
    let d = norm(dir);
    !d.is_empty() && path.split(';').any(|e| norm(e) == d)
}

/// `path` with `dir` appended, or `None` when it is there already. Empty entries are not kept or added.
pub(crate) fn path_add(path: &str, dir: &str) -> Option<String> {
    if path_contains(path, dir) {
        return None;
    }
    let mut parts: Vec<&str> = path.split(';').filter(|e| !e.trim().is_empty()).collect();
    parts.push(dir.trim_end_matches('\\'));
    Some(parts.join(";"))
}

/// `path` without any entry equal to `dir`, or `None` when none was there. Every other entry is kept as it was written.
pub(crate) fn path_remove(path: &str, dir: &str) -> Option<String> {
    if !path_contains(path, dir) {
        return None;
    }
    let d = norm(dir);
    Some(path.split(';').filter(|e| !e.trim().is_empty() && norm(e) != d).collect::<Vec<_>>().join(";"))
}

// ---- the registry ---------------------------------------------------------------------------------------------------

#[cfg(windows)]
mod reg {
    use super::{RECORD_KEY, RECORD_VALUE};
    use winreg::{
        enums::{RegType, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_EXPAND_SZ, REG_SZ},
        RegKey, RegValue,
    };

    fn env_key(write: bool) -> std::io::Result<RegKey> {
        let root = RegKey::predef(HKEY_CURRENT_USER);
        if write {
            root.create_subkey_with_flags("Environment", KEY_READ | KEY_SET_VALUE).map(|(k, _)| k)
        } else {
            root.open_subkey_with_flags("Environment", KEY_READ)
        }
    }

    /// The user's PATH as written (not expanded), and its registry type (absent: expandable, which is what Windows makes).
    pub fn read_path() -> std::io::Result<(String, RegType)> {
        match env_key(false).and_then(|k| k.get_raw_value("Path")) {
            Ok(v) => {
                let units: Vec<u16> = v.bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                let s = String::from_utf16_lossy(&units);
                Ok((s.trim_end_matches('\0').to_string(), if v.vtype == REG_SZ { REG_SZ } else { REG_EXPAND_SZ }))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok((String::new(), REG_EXPAND_SZ)),
            Err(e) => Err(e),
        }
    }

    pub fn write_path(value: &str, vtype: RegType) -> std::io::Result<()> {
        let mut bytes: Vec<u8> = value.encode_utf16().chain(std::iter::once(0)).flat_map(u16::to_le_bytes).collect();
        bytes.shrink_to_fit();
        env_key(true)?.set_raw_value("Path", &RegValue { bytes: bytes.into(), vtype })?;
        broadcast_environment_change();
        Ok(())
    }

    /// Tells open windows (Explorer, new terminals) that the environment changed, so a new console sees the new PATH.
    fn broadcast_environment_change() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE};
        let env: Vec<u16> = "Environment".encode_utf16().chain(std::iter::once(0)).collect();
        let mut result = 0usize;
        // SAFETY: `env` is a NUL-terminated UTF-16 string that outlives the call; the result pointer is a local.
        unsafe {
            SendMessageTimeoutW(HWND_BROADCAST, WM_SETTINGCHANGE, 0, env.as_ptr() as isize, SMTO_ABORTIFHUNG, 5000, &mut result);
        }
    }

    pub fn record() -> Option<String> {
        RegKey::predef(HKEY_CURRENT_USER).open_subkey(RECORD_KEY).and_then(|k| k.get_value::<String, _>(RECORD_VALUE)).ok().filter(|s| !s.is_empty())
    }

    pub fn set_record(dir: &str) -> std::io::Result<()> {
        let (k, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(RECORD_KEY)?;
        k.set_value(RECORD_VALUE, &dir)
    }

    pub fn clear_record() {
        if let Ok(k) = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(RECORD_KEY, KEY_SET_VALUE) {
            let _ = k.delete_value(RECORD_VALUE);
        }
    }
}

#[cfg(not(windows))]
mod reg {
    pub fn read_path() -> std::io::Result<(String, u32)> {
        Ok((String::new(), 0))
    }
    pub fn write_path(_: &str, _: u32) -> std::io::Result<()> {
        Err(std::io::Error::other("the user PATH switch is Windows only"))
    }
    pub fn record() -> Option<String> {
        None
    }
    pub fn set_record(_: &str) -> std::io::Result<()> {
        Ok(())
    }
    pub fn clear_record() {}
}

fn dir_text(d: &Path) -> String {
    d.display().to_string().trim_end_matches('\\').to_string()
}

fn failed(e: impl std::fmt::Display) -> String {
    err(Code::CliPathFailed, &[("detail", json!(e.to_string()))])
}

/// Adds `dir` to the user's PATH (when it is not there) and records that the app did it. Returns whether the PATH changed.
fn add_to_path(dir: &str) -> std::io::Result<bool> {
    let (cur, ty) = reg::read_path()?;
    match path_add(&cur, dir) {
        Some(next) => {
            reg::write_path(&next, ty)?;
            reg::set_record(dir)?;
            Ok(true)
        }
        None => Ok(false),
    }
}

fn remove_from_path(dir: &str) -> std::io::Result<bool> {
    let (cur, ty) = reg::read_path()?;
    match path_remove(&cur, dir) {
        Some(next) => {
            reg::write_path(&next, ty)?;
            Ok(true)
        }
        None => Ok(false),
    }
}

/// Run by the uninstaller (`plinth-desktop.exe --remove-cli-path`, not for an update): removes the PATH entry the app added, if
/// it added one, and the record. Prints nothing and opens no window. Exit code 0 also when there was nothing to do.
pub fn remove_on_uninstall() -> i32 {
    let Some(dir) = reg::record() else { return 0 };
    let code = match remove_from_path(&dir) {
        Ok(_) => 0,
        Err(e) => {
            eprintln!("could not remove {dir} from the user PATH: {e}");
            1
        }
    };
    if code == 0 {
        reg::clear_record();
    }
    code
}

/// At start: when the app added its folder to the PATH and the install folder has moved since (a reinstall elsewhere), move the entry.
pub fn follow_install_folder() {
    let (Some(rec), Some(dir)) = (reg::record(), app_dir().map(|d| dir_text(&d))) else { return };
    if norm(&rec) == norm(&dir) || cli_exe().is_none() {
        return;
    }
    if remove_from_path(&rec).is_ok() && add_to_path(&dir).is_ok() {
        eprintln!("the plinth PATH entry moved from {rec} to {dir}");
    }
}

fn info() -> Value {
    let exe = cli_exe();
    let dir = exe.as_ref().and_then(|e| e.parent()).map(dir_text);
    let on_path = match (&dir, reg::read_path()) {
        (Some(d), Ok((p, _))) => path_contains(&p, d),
        _ => false,
    };
    let added = dir.as_deref().zip(reg::record()).is_some_and(|(d, r)| norm(d) == norm(&r));
    json!({
        "installed": exe.is_some(),
        "path": exe.as_ref().map(|p| p.display().to_string()),
        "dir": dir,
        "on_path": on_path,
        "added_by_plinth": added,
        // what to type once the PATH switch is on (or with the full path when it is off)
        "command": "plinth",
    })
}

/// Where `plinth.exe` is, and whether its folder is on the user's PATH.
#[tauri::command]
pub fn cli_info() -> Value {
    info()
}

#[derive(Deserialize)]
pub struct PathReq {
    on: bool,
}

/// The "Add plinth to my PATH" switch. Off removes the entry (and the record); on adds it. Only the user PATH is edited.
#[tauri::command]
pub fn cli_set_path(req: PathReq) -> Result<Value, String> {
    let exe = cli_exe().ok_or_else(|| err(Code::CliNotInstalled, &[]))?;
    let dir = dir_text(exe.parent().ok_or_else(|| err(Code::CliNotInstalled, &[]))?);
    if req.on {
        add_to_path(&dir).map_err(failed)?;
    } else {
        remove_from_path(&dir).map_err(failed)?;
        reg::clear_record();
    }
    Ok(info())
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIR: &str = r"C:\Users\someone\AppData\Local\Plinth";

    #[test]
    fn contains_ignores_case_quotes_slashes_and_trailing_backslash() {
        let p = r#"C:\Windows;"c:/users/SOMEONE/appdata/local/plinth\";%USERPROFILE%\bin"#;
        assert!(path_contains(p, DIR));
        assert!(path_contains(p, &format!("{DIR}\\")));
        assert!(!path_contains(p, r"C:\Users\someone\AppData\Local\Plinth2"));
        assert!(!path_contains(p, r"C:\Users\someone\AppData\Local"), "a parent folder is not the folder");
        assert!(!path_contains("", DIR));
        assert!(!path_contains(p, ""), "an empty folder is never on the PATH");
    }

    #[test]
    fn add_appends_once_and_keeps_the_rest_as_written() {
        let p = r"C:\Windows;%USERPROFILE%\bin;";
        let a = path_add(p, DIR).unwrap();
        assert_eq!(a, format!(r"C:\Windows;%USERPROFILE%\bin;{DIR}"), "no empty entry is left behind, %VAR% stays unexpanded");
        assert_eq!(path_add(&a, DIR), None, "the second add changes nothing");
        assert_eq!(path_add("", DIR).unwrap(), DIR);
        assert_eq!(path_add(p, &format!("{DIR}\\")).unwrap(), format!(r"C:\Windows;%USERPROFILE%\bin;{DIR}"), "a trailing backslash is not added");
    }

    #[test]
    fn remove_takes_only_that_folder() {
        let p = format!(r"C:\Windows;{DIR};%USERPROFILE%\bin;{}\", DIR.to_uppercase());
        assert_eq!(path_remove(&p, DIR).unwrap(), r"C:\Windows;%USERPROFILE%\bin", "both spellings go, the others stay in order");
        assert_eq!(path_remove(r"C:\Windows", DIR), None);
        assert_eq!(path_remove(&format!("{DIR}"), DIR).unwrap(), "");
        // adding and removing returns the original text
        let base = r"C:\Windows;%USERPROFILE%\bin";
        assert_eq!(path_remove(&path_add(base, DIR).unwrap(), DIR).unwrap(), base);
    }
}
