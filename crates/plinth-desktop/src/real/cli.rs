//! The command line that ships with the app: where the `plinth` binary is, and the "Add plinth to my PATH" switch.
//!
//! The setup puts `plinth.exe` (Linux: `plinth`) next to the app binary in the per-user install folder. On Linux the `.deb`
//! installs the command line in `/usr/bin` beside the app, and the AppImage carries it there too (`usr/bin/plinth`, which its
//! `AppRun` also puts first on PATH), so [`cli_exe`] finds it next to the app. Packages from 0.1.5 and 0.1.6 staged it at
//! `usr/lib/Plinth/plinth` instead; [`cli_exe`] still looks there for those.
//!
//! The switch edits only the user's PATH (`HKCU\Environment`, `Path`, keeping its registry type) and tells running programs
//! with `WM_SETTINGCHANGE`. It is off by default and never touches the machine PATH.
//!
//! The AppImage is the one place the switch must not be offered: the command line is found at `$APPDIR/usr/bin/plinth`,
//! and `$APPDIR` is a temporary mount that is gone when the app exits, so an entry pointing at it would be dead in the next
//! terminal. [`in_appimage`] names that case, [`info`] reports it as `appimage`, and Settings shows a note about the `.deb`
//! instead of the switch.
//!
//! **Ownership.** The app takes back only what it added. `HKCU\Software\SC117\Plinth\CliPathEntry` holds the exact text of the
//! entry the app appended to the PATH; no record means the app owns nothing. The order is fixed:
//!
//! * Turning on: if the folder is on the PATH already (in any spelling, so it is the user's own), nothing is written and nothing
//!   is recorded. Otherwise the record is written first. If that fails the PATH is not touched. Then the PATH is written; if that
//!   fails the record goes back to what it was.
//! * Turning off: the PATH is written first, without the one last segment that is exactly the recorded text; every other segment,
//!   empty ones included, stays where it was. Then the record is removed. A matching entry of the user's own (no record) stays.
//! * The uninstaller runs `plinth-desktop.exe --remove-cli-path`, which does the same as turning off (an update keeps both PATH
//!   entry and record).
//!
//! The app and the command line share one data folder and one `settings.json` (`plinth_runtime::settings::data_dir`), so nothing
//! about them is stored here.

use super::errors::err;
use plinth_core::msg::Code;
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// Where the app records the entry it put on the user's PATH (the uninstaller reads it through `--remove-cli-path`). Windows only: off Windows the PATH switch has no store behind it.
#[cfg(windows)]
const RECORD_KEY: &str = r"Software\SC117\Plinth";
#[cfg(windows)]
const RECORD_VALUE: &str = "CliPathEntry";
/// The binary name of the command line this platform ships: `plinth.exe` on Windows, `plinth` elsewhere.
#[cfg(windows)]
const CLI_FILE: &str = "plinth.exe";
#[cfg(not(windows))]
const CLI_FILE: &str = "plinth";

/// The folder the running app lives in (and where the setup put `plinth.exe`; inside an AppImage, `$APPDIR/usr/bin`).
fn app_dir() -> Option<PathBuf> {
    std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf))
}

/// Where the Linux packages up to 0.1.6 staged the bundled command line, relative to the prefix the app runs from:
/// `usr/lib/Plinth/plinth`. The `.deb` always had a copy in `usr/bin`; from 0.1.7 the AppImage puts it in `usr/bin` too, so
/// this is only a fallback for the older packages.
const PACKAGE_CLI: &str = "lib/Plinth";

/// The package root the app runs from, when it runs from inside an AppImage: its `AppRun` exports `$APPDIR` (the mount point).
fn appimage_dir() -> Option<PathBuf> {
    std::env::var_os("APPDIR").map(PathBuf::from).filter(|d| d.is_absolute())
}

/// The file the app was started from, when the AppImage runtime started it: `$APPIMAGE` names the `.AppImage` and sits beside
/// `$APPDIR` in the environment.
fn appimage_file() -> Option<PathBuf> {
    std::env::var_os("APPIMAGE").map(PathBuf::from).filter(|f| f.is_absolute())
}

/// Whether `app` is under an AppImage mount: the runtime mounts the package at `/tmp/.mount_<name><random>/` and runs
/// `<mount>/usr/bin/plinth-desktop`, so one folder of the path is named `.mount_...`.
fn under_appimage_mount(app: &Path) -> bool {
    app.components().any(|c| c.as_os_str().to_string_lossy().starts_with(".mount_"))
}

/// Whether the app runs from inside an AppImage, where the command line it finds lives on a mount that disappears on exit:
/// `$APPDIR`/`$APPIMAGE` name the package, or the executable is under the temporary mount. A developer build, the Windows
/// setup, the `.deb`'s `/usr/bin` and an extracted `squashfs-root` tree are all folders that stay, so none of them is this.
fn in_appimage(app: &Path, appdir: Option<&Path>, appimage: Option<&Path>) -> bool {
    appdir.is_some() || appimage.is_some() || under_appimage_mount(app)
}

/// [`in_appimage`] for this process: what the environment says about the package it runs from, and where its executable is.
fn running_from_appimage() -> bool {
    let app = std::env::current_exe().unwrap_or_default();
    in_appimage(&app, appimage_dir().as_deref(), appimage_file().as_deref())
}

/// Where the bundled command line may be, in the order it is looked for. The folder next to the app comes first, so a real
/// installation (the Windows setup, the `.deb`'s `/usr/bin/plinth`, the AppImage's `usr/bin/plinth`, a developer build)
/// always wins over a packaged copy. Then the older AppImage layouts: the mount `$APPDIR` that the package's `AppRun` exports
/// (the app in `usr/bin`, the command line in `usr/lib/Plinth`), and the same tree after `--appimage-extract`, where the app
/// is run from `squashfs-root/usr/bin` with no `$APPDIR` set and the command line is one prefix up, in
/// `squashfs-root/usr/lib/Plinth`.
fn cli_candidates(app: &Path, appdir: Option<&Path>) -> Vec<PathBuf> {
    let mut out = vec![app.join(CLI_FILE)];
    if let Some(root) = appdir {
        out.push(root.join("usr").join(PACKAGE_CLI).join(CLI_FILE));
    }
    if let Some(usr) = app.parent() {
        out.push(usr.join(PACKAGE_CLI).join(CLI_FILE));
    }
    out
}

/// The first candidate that is a file.
fn find_cli(app: &Path, appdir: Option<&Path>) -> Option<PathBuf> {
    cli_candidates(app, appdir).into_iter().find(|p| p.is_file())
}

/// The bundled command line, when it is there: next to the app, or in the package the AppImage carries it in (issue #87).
pub fn cli_exe() -> Option<PathBuf> {
    find_cli(&app_dir()?, appimage_dir().as_deref())
}

// ---- PATH text: pure, tested ----------------------------------------------------------------------------------------

fn norm(s: &str) -> String {
    s.trim().trim_matches('"').replace('/', "\\").trim_end_matches('\\').to_lowercase()
}

/// Whether `dir` is one of the `;`-separated entries of `path` (case, quotes and a trailing backslash do not matter). Used to
/// tell that a folder is on the PATH already, whoever put it there.
pub(crate) fn path_contains(path: &str, dir: &str) -> bool {
    let d = norm(dir);
    !d.is_empty() && path.split(';').any(|e| norm(e) == d)
}

/// `path` with `entry` appended as a new last segment, or `None` when the folder is on the PATH already in any spelling (then it
/// is not ours to add and not ours to remove later). Everything that was there stays byte for byte, empty segments included, so
/// [`path_remove_owned`] gives the original text back.
pub(crate) fn path_add(path: &str, entry: &str) -> Option<String> {
    if path_contains(path, entry) {
        return None;
    }
    Some(if path.is_empty() { entry.to_string() } else { format!("{path};{entry}") })
}

/// `path` without the last segment that is exactly `entry` (the text the app wrote; a different spelling is somebody else's
/// entry). `None` when no segment is exactly that. Every other segment stays as it was, in order, empty ones included.
pub(crate) fn path_remove_owned(path: &str, entry: &str) -> Option<String> {
    let mut parts: Vec<&str> = path.split(';').collect();
    let i = parts.iter().rposition(|e| *e == entry)?;
    parts.remove(i);
    Some(parts.join(";"))
}

// ---- what the switch does, over a store so that every failure order can be tested --------------------------------------

/// The user PATH and the ownership record.
pub(crate) trait PathStore {
    /// The registry type of the PATH value, kept when it is written back.
    type Ty: Clone;
    fn read_path(&self) -> std::io::Result<(String, Self::Ty)>;
    fn write_path(&self, value: &str, ty: Self::Ty) -> std::io::Result<()>;
    /// The recorded entry; `None` when the app owns nothing.
    fn record(&self) -> Option<String>;
    fn set_record(&self, entry: &str) -> std::io::Result<()>;
    fn clear_record(&self) -> std::io::Result<()>;
}

/// Turn on for `entry`. `Ok(true)`: the app appended it. `Ok(false)`: the folder was on the PATH already, nothing was written.
pub(crate) fn enable<S: PathStore>(s: &S, entry: &str) -> std::io::Result<bool> {
    let (cur, ty) = s.read_path()?;
    let Some(next) = path_add(&cur, entry) else { return Ok(false) };
    let before = s.record();
    // 1. the claim first: when it cannot be written the PATH stays as it is
    s.set_record(entry)?;
    // 2. the PATH: when it cannot be written the claim goes back to what it was
    if let Err(e) = s.write_path(&next, ty.clone()) {
        let _ = match &before {
            Some(b) => s.set_record(b),
            None => s.clear_record(),
        };
        return Err(e);
    }
    Ok(true)
}

/// Turn off. `Ok(true)`: the app owned an entry and it is gone (or was gone already). `Ok(false)`: the app owns nothing, so
/// nothing was touched.
pub(crate) fn disable<S: PathStore>(s: &S) -> std::io::Result<bool> {
    let Some(entry) = s.record() else { return Ok(false) };
    let (cur, ty) = s.read_path()?;
    if let Some(next) = path_remove_owned(&cur, &entry) {
        // when this fails the record stays: the entry is still ours
        s.write_path(&next, ty.clone())?;
    }
    s.clear_record()?;
    Ok(true)
}

/// The install folder moved (a reinstall elsewhere): move the entry the app owns to `new_entry`. Returns the old entry when it
/// was moved. Nothing happens when the app owns nothing, when the old entry is no longer on the PATH (the user took it out: that
/// is respected, and the record is dropped), or when `new_entry` is on the PATH already (the user's own: the old entry is taken
/// out and the app owns nothing then).
pub(crate) fn follow<S: PathStore>(s: &S, new_entry: &str) -> std::io::Result<Option<String>> {
    let Some(old) = s.record() else { return Ok(None) };
    if old == new_entry {
        return Ok(None);
    }
    let (cur, ty) = s.read_path()?;
    let Some(without_old) = path_remove_owned(&cur, &old) else {
        s.clear_record()?;
        return Ok(None);
    };
    match path_add(&without_old, new_entry) {
        Some(next) => {
            s.set_record(new_entry)?;
            if let Err(e) = s.write_path(&next, ty.clone()) {
                let _ = s.set_record(&old);
                return Err(e);
            }
            Ok(Some(old))
        }
        None => {
            s.write_path(&without_old, ty.clone())?;
            s.clear_record()?;
            Ok(Some(old))
        }
    }
}

// ---- the registry ---------------------------------------------------------------------------------------------------

#[cfg(windows)]
mod reg {
    use super::{PathStore, RECORD_KEY, RECORD_VALUE};
    use winreg::{
        enums::{RegType, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_EXPAND_SZ, REG_SZ},
        RegKey, RegValue,
    };

    pub struct Registry;

    fn env_key(write: bool) -> std::io::Result<RegKey> {
        let root = RegKey::predef(HKEY_CURRENT_USER);
        if write {
            root.create_subkey_with_flags("Environment", KEY_READ | KEY_SET_VALUE).map(|(k, _)| k)
        } else {
            root.open_subkey_with_flags("Environment", KEY_READ)
        }
    }

    impl PathStore for Registry {
        type Ty = RegType;

        /// The user's PATH as written (not expanded), and its registry type (absent: expandable, which is what Windows makes).
        fn read_path(&self) -> std::io::Result<(String, RegType)> {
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

        fn write_path(&self, value: &str, vtype: RegType) -> std::io::Result<()> {
            let mut bytes: Vec<u8> = value.encode_utf16().chain(std::iter::once(0)).flat_map(u16::to_le_bytes).collect();
            bytes.shrink_to_fit();
            env_key(true)?.set_raw_value("Path", &RegValue { bytes: bytes.into(), vtype })?;
            broadcast_environment_change();
            Ok(())
        }

        fn record(&self) -> Option<String> {
            RegKey::predef(HKEY_CURRENT_USER).open_subkey(RECORD_KEY).and_then(|k| k.get_value::<String, _>(RECORD_VALUE)).ok().filter(|s| !s.is_empty())
        }

        fn set_record(&self, entry: &str) -> std::io::Result<()> {
            let (k, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(RECORD_KEY)?;
            k.set_value(RECORD_VALUE, &entry)
        }

        /// Removes the record. When the value cannot be deleted it is emptied, which reads as "no record" too.
        fn clear_record(&self) -> std::io::Result<()> {
            let k = match RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(RECORD_KEY, KEY_SET_VALUE) {
                Ok(k) => k,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(e) => return Err(e),
            };
            match k.delete_value(RECORD_VALUE) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(_) => k.set_value(RECORD_VALUE, &""),
            }
        }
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
}

#[cfg(not(windows))]
mod reg {
    use super::PathStore;

    pub struct Registry;

    impl PathStore for Registry {
        type Ty = u32;
        fn read_path(&self) -> std::io::Result<(String, u32)> {
            Ok((String::new(), 0))
        }
        fn write_path(&self, _: &str, _: u32) -> std::io::Result<()> {
            Err(std::io::Error::other("the user PATH switch is Windows only"))
        }
        fn record(&self) -> Option<String> {
            None
        }
        fn set_record(&self, _: &str) -> std::io::Result<()> {
            Ok(())
        }
        fn clear_record(&self) -> std::io::Result<()> {
            Ok(())
        }
    }
}

use reg::Registry;

fn dir_text(d: &Path) -> String {
    d.display().to_string().trim_end_matches('\\').to_string()
}

fn failed(e: impl std::fmt::Display) -> String {
    err(Code::CliPathFailed, &[("detail", json!(e.to_string()))])
}

/// Run by the uninstaller (`plinth-desktop.exe --remove-cli-path`, not for an update): takes back the PATH entry the app added, if
/// it added one, and the record. Prints nothing on success and opens no window. Exit code 0 also when there was nothing to do;
/// 1 when the PATH or the record could not be written (the record is kept then, so the entry stays traceable).
pub fn remove_on_uninstall() -> i32 {
    match disable(&Registry) {
        Ok(_) => 0,
        Err(e) => {
            eprintln!("could not take the plinth entry back from the user PATH: {e}");
            1
        }
    }
}

/// At start: when the app added its folder to the PATH and the install folder has moved since (a reinstall elsewhere), move the entry.
pub fn follow_install_folder() {
    let Some(dir) = app_dir().map(|d| dir_text(&d)) else { return };
    if cli_exe().is_none() {
        return;
    }
    match follow(&Registry, &dir) {
        Ok(Some(old)) => eprintln!("the plinth PATH entry moved from {old} to {dir}"),
        Ok(None) => {}
        Err(e) => eprintln!("the plinth PATH entry could not be moved to {dir}: {e}"),
    }
}

fn info() -> Value {
    let exe = cli_exe();
    let dir = exe.as_ref().and_then(|e| e.parent()).map(dir_text);
    let on_path = match (&dir, Registry.read_path()) {
        (Some(d), Ok((p, _))) => path_contains(&p, d),
        _ => false,
    };
    // the record names the exact entry the app wrote: it counts only while that entry is the folder of this install
    let added = dir.as_deref().zip(Registry.record()).is_some_and(|(d, r)| norm(d) == norm(&r));
    json!({
        "installed": exe.is_some(),
        "path": exe.as_ref().map(|p| p.display().to_string()),
        "dir": dir,
        "on_path": on_path,
        "added_by_plinth": added,
        // this run is the AppImage: the folder above is a temporary mount, so Settings offers a note instead of the PATH switch
        "appimage": running_from_appimage(),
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

/// The "Add plinth to my PATH" switch. Off takes back only the entry the app added; on adds it (unless the folder is on the PATH
/// already). Only the user PATH is edited.
#[tauri::command]
pub fn cli_set_path(req: PathReq) -> Result<Value, String> {
    let exe = cli_exe().ok_or_else(|| err(Code::CliNotInstalled, &[]))?;
    let dir = dir_text(exe.parent().ok_or_else(|| err(Code::CliNotInstalled, &[]))?);
    if req.on {
        enable(&Registry, &dir).map_err(failed)?;
    } else {
        disable(&Registry).map_err(failed)?;
    }
    Ok(info())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::io::{Error, ErrorKind};

    const DIR: &str = r"C:\Users\someone\AppData\Local\Plinth";

    fn touch(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"").unwrap();
    }

    /// Issue #87: the AppImage did not put the command line next to the app in `usr/bin`; up to 0.1.6 it staged it in
    /// `usr/lib/Plinth/plinth` (beside the app's resources), and 0.1.7 puts it in `usr/bin`. The discovery has to know both
    /// shapes of the package, and a real installation still wins over a packaged copy.
    #[test]
    fn the_command_line_is_found_next_to_the_app_and_in_the_packaged_layout() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let packaged = |prefix: &Path| prefix.join("usr").join(PACKAGE_CLI).join(CLI_FILE);

        // a real installation next to the app (the Windows install folder, the .deb's /usr/bin) is tried first, even when a
        // packaged copy is there too
        let install = root.join("Plinth");
        let mount = root.join("mount");
        touch(&install.join(CLI_FILE));
        touch(&packaged(&mount));
        assert_eq!(
            cli_candidates(&install, Some(&mount)),
            [install.join(CLI_FILE), packaged(&mount), root.join(PACKAGE_CLI).join(CLI_FILE)],
            "next to the app, the $APPDIR mount, then the prefix above the app"
        );
        assert_eq!(find_cli(&install, Some(&mount)), Some(install.join(CLI_FILE)), "the real installation wins");

        // an AppImage run through its AppRun: the app is in $APPDIR/usr/bin, the command line in $APPDIR/usr/lib/Plinth
        let app = mount.join("usr").join("bin");
        assert_eq!(find_cli(&app, Some(&mount)), Some(packaged(&mount)), "$APPDIR/usr/lib/Plinth/plinth");
        assert_eq!(find_cli(&app, None), Some(packaged(&mount)), "the prefix above the app finds it without $APPDIR too");

        // the same package after --appimage-extract: the app is squashfs-root/usr/bin/plinth-desktop and $APPDIR is not set
        let extracted = root.join("squashfs-root");
        touch(&extracted.join("usr").join("bin").join("plinth-desktop"));
        touch(&packaged(&extracted));
        let app = extracted.join("usr").join("bin");
        assert_eq!(find_cli(&app, None), Some(packaged(&extracted)), "squashfs-root/usr/lib/Plinth/plinth");

        // $APPDIR alone is enough when the app is not in the prefix (only the environment names the package)
        let elsewhere = root.join("elsewhere");
        assert_eq!(find_cli(&elsewhere, Some(&mount)), Some(packaged(&mount)), "the mount point names the package");
        assert_eq!(find_cli(&elsewhere, None), None, "nothing is guessed from an unrelated folder");

        // a development build with no command line anywhere is still reported missing
        assert_eq!(find_cli(&root.join("empty"), Some(&root.join("no-mount"))), None);
    }

    /// The AppImage is the one run where the PATH switch must not offer itself (the follow-up to issue #87): `$APPDIR` and
    /// `$APPIMAGE` name the package, and the executable sits under the runtime's `/tmp/.mount_...` mount, which is gone when
    /// the app exits. The Windows setup, the `.deb`'s `/usr/bin` and a developer build are real folders and keep the switch.
    #[test]
    fn only_a_run_inside_the_appimage_is_named_as_the_appimage() {
        let mount = Path::new("/tmp/.mount_Plinth1a2b3c");
        let app = mount.join("usr").join("bin").join("plinth-desktop");
        let file = Path::new("/home/someone/Downloads/Plinth_0.1.5_amd64.AppImage");
        assert!(in_appimage(&app, Some(mount), Some(file)), "the AppRun mount and the runtime's file");
        // either variable alone is enough: $APPDIR comes from AppRun, $APPIMAGE from the runtime itself
        assert!(in_appimage(Path::new("/usr/bin/plinth-desktop"), Some(mount), None));
        assert!(in_appimage(Path::new("/usr/bin/plinth-desktop"), None, Some(file)));
        assert!(in_appimage(&app, None, None), "the mount in the executable's own path is enough");

        // a real installation keeps the switch
        assert!(!in_appimage(Path::new("/usr/bin"), None, None), "the .deb");
        assert!(!in_appimage(Path::new(r"C:\Users\someone\AppData\Local\Plinth"), None, None), "the Windows install folder");
        assert!(!in_appimage(Path::new("/home/someone/plinth/target/debug"), None, None), "a developer build");
        // an extracted tree is a folder that stays, and a longer name that merely contains `.mount_` is nobody's mount
        assert!(!in_appimage(Path::new("/home/someone/squashfs-root/usr/bin"), None, None));
        assert!(!in_appimage(Path::new("/home/someone/my.mount_notes/usr/bin"), None, None));
    }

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
    fn add_appends_once_and_keeps_everything_else_byte_for_byte() {
        let p = r"C:\Windows;%USERPROFILE%\bin;";
        let a = path_add(p, DIR).unwrap();
        assert_eq!(a, format!(r"C:\Windows;%USERPROFILE%\bin;;{DIR}"), "the empty last segment stays, %VAR% stays unexpanded");
        assert_eq!(path_add(&a, DIR), None, "the second add changes nothing");
        assert_eq!(path_add("", DIR).unwrap(), DIR);
        assert_eq!(path_add(r"C:\a", &format!("{}", DIR.to_uppercase())), Some(format!(r"C:\a;{}", DIR.to_uppercase())));
        assert_eq!(path_add(&format!("{}\\", DIR.to_lowercase()), DIR), None, "a user entry in another spelling counts as there");
    }

    #[test]
    fn remove_takes_exactly_the_written_entry_once_and_keeps_empty_segments_and_order() {
        let p = format!(r"C:\Windows;;{DIR};%USERPROFILE%\bin;{};{DIR}", DIR.to_uppercase());
        // only the last exact match goes; the other spellings and the earlier identical one are the user's
        assert_eq!(path_remove_owned(&p, DIR).unwrap(), format!(r"C:\Windows;;{DIR};%USERPROFILE%\bin;{}", DIR.to_uppercase()));
        assert_eq!(path_remove_owned(r"C:\Windows", DIR), None);
        assert_eq!(path_remove_owned(&format!("{DIR}\\"), DIR), None, "a trailing backslash is a different text");
        assert_eq!(path_remove_owned(DIR, DIR).unwrap(), "");
        // add then remove returns the original text, whatever the empty segments were
        for base in ["", r"C:\Windows;%USERPROFILE%\bin", r"C:\a;", r"C:\a;;", ";", r";C:\a;;C:\b;"] {
            assert_eq!(path_remove_owned(&path_add(base, DIR).unwrap(), DIR).unwrap(), base, "base {base:?}");
        }
    }

    /// An in-memory PATH and record with switchable failures. `ty` stands for REG_SZ (0) and REG_EXPAND_SZ (1).
    struct Fake {
        path: RefCell<(String, u8)>,
        record: RefCell<Option<String>>,
        fail_set_record: RefCell<bool>,
        fail_write_path: RefCell<bool>,
        fail_clear_record: RefCell<bool>,
        fail_read_path: RefCell<bool>,
        log: RefCell<Vec<String>>,
    }

    impl Fake {
        fn new(path: &str, ty: u8, record: Option<&str>) -> Fake {
            Fake {
                path: RefCell::new((path.to_string(), ty)),
                record: RefCell::new(record.map(String::from)),
                fail_set_record: RefCell::new(false),
                fail_write_path: RefCell::new(false),
                fail_clear_record: RefCell::new(false),
                fail_read_path: RefCell::new(false),
                log: RefCell::new(Vec::new()),
            }
        }
        fn path(&self) -> String {
            self.path.borrow().0.clone()
        }
        fn ty(&self) -> u8 {
            self.path.borrow().1
        }
        fn record(&self) -> Option<String> {
            self.record.borrow().clone()
        }
    }

    impl PathStore for Fake {
        type Ty = u8;
        fn read_path(&self) -> std::io::Result<(String, u8)> {
            if *self.fail_read_path.borrow() {
                return Err(Error::new(ErrorKind::PermissionDenied, "read refused"));
            }
            Ok(self.path.borrow().clone())
        }
        fn write_path(&self, value: &str, ty: u8) -> std::io::Result<()> {
            self.log.borrow_mut().push("write_path".into());
            if *self.fail_write_path.borrow() {
                return Err(Error::new(ErrorKind::PermissionDenied, "write refused"));
            }
            *self.path.borrow_mut() = (value.to_string(), ty);
            Ok(())
        }
        fn record(&self) -> Option<String> {
            self.record.borrow().clone()
        }
        fn set_record(&self, entry: &str) -> std::io::Result<()> {
            self.log.borrow_mut().push("set_record".into());
            if *self.fail_set_record.borrow() {
                return Err(Error::new(ErrorKind::PermissionDenied, "record refused"));
            }
            *self.record.borrow_mut() = Some(entry.to_string());
            Ok(())
        }
        fn clear_record(&self) -> std::io::Result<()> {
            self.log.borrow_mut().push("clear_record".into());
            if *self.fail_clear_record.borrow() {
                return Err(Error::new(ErrorKind::PermissionDenied, "clear refused"));
            }
            *self.record.borrow_mut() = None;
            Ok(())
        }
    }

    #[test]
    fn turning_on_records_first_then_writes_and_keeps_the_registry_type() {
        for ty in [0u8, 1u8] {
            let f = Fake::new(r"C:\Windows;%USERPROFILE%\bin", ty, None);
            assert!(enable(&f, DIR).unwrap());
            assert_eq!(f.path(), format!(r"C:\Windows;%USERPROFILE%\bin;{DIR}"));
            assert_eq!(f.ty(), ty, "REG_SZ stays REG_SZ, REG_EXPAND_SZ stays REG_EXPAND_SZ");
            assert_eq!(f.record().as_deref(), Some(DIR));
            assert_eq!(*f.log.borrow(), ["set_record", "write_path"], "the record comes before the PATH");
        }
    }

    #[test]
    fn when_the_record_cannot_be_written_the_path_is_not_touched() {
        let f = Fake::new(r"C:\Windows", 1, None);
        *f.fail_set_record.borrow_mut() = true;
        assert!(enable(&f, DIR).is_err());
        assert_eq!(f.path(), r"C:\Windows");
        assert_eq!(f.record(), None);
        assert!(!f.log.borrow().contains(&"write_path".to_string()), "the PATH was never written");
    }

    #[test]
    fn when_the_path_cannot_be_written_the_record_is_rolled_back() {
        // no record before: it is removed again
        let f = Fake::new(r"C:\Windows", 1, None);
        *f.fail_write_path.borrow_mut() = true;
        assert!(enable(&f, DIR).is_err());
        assert_eq!(f.path(), r"C:\Windows");
        assert_eq!(f.record(), None, "no claim without an entry");
        // an older record (another folder) before: it comes back as it was
        let f = Fake::new(r"C:\Windows", 1, Some(r"D:\Old\Plinth"));
        *f.fail_write_path.borrow_mut() = true;
        assert!(enable(&f, DIR).is_err());
        assert_eq!(f.record().as_deref(), Some(r"D:\Old\Plinth"));
    }

    #[test]
    fn a_user_entry_identical_to_plinths_folder_is_never_claimed_or_removed() {
        // it existed before the app was asked: turning on writes nothing and records nothing
        for existing in [DIR.to_string(), DIR.to_uppercase(), format!("\"{DIR}\\\"")] {
            let before = format!(r"C:\Windows;{existing};D:\x");
            let f = Fake::new(&before, 0, None);
            assert!(!enable(&f, DIR).unwrap(), "{existing}");
            assert_eq!(f.path(), before);
            assert_eq!(f.record(), None);
            assert!(f.log.borrow().is_empty(), "nothing was written: {:?}", f.log.borrow());
            // turning off the switch afterwards leaves it alone too
            assert!(!disable(&f).unwrap());
            assert_eq!(f.path(), before);
        }
    }

    #[test]
    fn turning_off_removes_only_what_the_app_wrote_and_keeps_the_rest_as_it_was() {
        // the user has the same folder in another spelling (earlier) and the app's exact entry was appended last
        let user_copy = DIR.to_uppercase();
        let base = format!(r"C:\Windows;;{user_copy};%USERPROFILE%\bin;");
        let f = Fake::new(&base, 1, None);
        // the user's spelling is "on the PATH already", so the app would not add; simulate a state where the app owns DIR anyway
        *f.record.borrow_mut() = Some(DIR.to_string());
        *f.path.borrow_mut() = (format!("{base};{DIR}"), 1);
        assert!(disable(&f).unwrap());
        assert_eq!(f.path(), base, "the user's entry, the empty segments and the order are exactly as before");
        assert_eq!(f.ty(), 1);
        assert_eq!(f.record(), None);
        assert_eq!(*f.log.borrow(), ["write_path", "clear_record"], "the PATH first, then the record");
    }

    #[test]
    fn turning_off_without_a_record_changes_nothing_even_if_the_folder_is_on_the_path() {
        let f = Fake::new(&format!(r"C:\Windows;{DIR}"), 0, None);
        assert!(!disable(&f).unwrap());
        assert_eq!(f.path(), format!(r"C:\Windows;{DIR}"));
        assert!(f.log.borrow().is_empty());
    }

    #[test]
    fn when_the_path_cannot_be_written_on_turning_off_the_record_stays() {
        let f = Fake::new(&format!(r"C:\Windows;{DIR}"), 0, Some(DIR));
        *f.fail_write_path.borrow_mut() = true;
        assert!(disable(&f).is_err());
        assert_eq!(f.record().as_deref(), Some(DIR), "the entry is still the app's, so it stays traceable");
        assert_eq!(f.path(), format!(r"C:\Windows;{DIR}"));
        // and when the PATH cannot even be read
        let f = Fake::new(&format!(r"C:\Windows;{DIR}"), 0, Some(DIR));
        *f.fail_read_path.borrow_mut() = true;
        assert!(disable(&f).is_err());
        assert_eq!(f.record().as_deref(), Some(DIR));
    }

    #[test]
    fn a_record_whose_entry_the_user_already_removed_is_dropped_without_touching_the_path() {
        let f = Fake::new(r"C:\Windows;%USERPROFILE%\bin;", 1, Some(DIR));
        assert!(disable(&f).unwrap());
        assert_eq!(f.path(), r"C:\Windows;%USERPROFILE%\bin;");
        assert!(!f.log.borrow().contains(&"write_path".to_string()));
        assert_eq!(f.record(), None);
    }

    #[test]
    fn the_uninstaller_does_the_same_as_turning_off() {
        let f = Fake::new(&format!(r"C:\Windows;{DIR}"), 1, Some(DIR));
        assert!(disable(&f).unwrap());
        assert_eq!(f.path(), r"C:\Windows");
        assert_eq!(f.record(), None);
        // an update does not run it at all (the installer skips the helper), so there is nothing here to test for that
    }

    #[test]
    fn a_moved_install_folder_moves_only_the_entry_the_app_owns() {
        let new = r"D:\Apps\Plinth";
        let f = Fake::new(&format!(r"C:\Windows;;{DIR};C:\x;"), 1, Some(DIR));
        assert_eq!(follow(&f, new).unwrap().as_deref(), Some(DIR));
        assert_eq!(f.path(), format!(r"C:\Windows;;C:\x;;{new}"));
        assert_eq!(f.record().as_deref(), Some(new));
        // nothing owned: nothing moves
        let f = Fake::new(&format!(r"C:\Windows;{DIR}"), 1, None);
        assert_eq!(follow(&f, new).unwrap(), None);
        assert_eq!(f.path(), format!(r"C:\Windows;{DIR}"));
        // the user already has the new folder: the old entry goes, the app owns nothing
        let f = Fake::new(&format!(r"C:\Windows;{DIR};{new}"), 1, Some(DIR));
        assert_eq!(follow(&f, new).unwrap().as_deref(), Some(DIR));
        assert_eq!(f.path(), format!(r"C:\Windows;{new}"));
        assert_eq!(f.record(), None);
        // the user removed the old entry by hand: that is respected, the record is dropped, nothing is added
        let f = Fake::new(r"C:\Windows", 1, Some(DIR));
        assert_eq!(follow(&f, new).unwrap(), None);
        assert_eq!(f.path(), r"C:\Windows");
        assert_eq!(f.record(), None);
        // a failed PATH write leaves the old record
        let f = Fake::new(&format!(r"C:\Windows;{DIR}"), 1, Some(DIR));
        *f.fail_write_path.borrow_mut() = true;
        assert!(follow(&f, new).is_err());
        assert_eq!(f.record().as_deref(), Some(DIR));
        assert_eq!(f.path(), format!(r"C:\Windows;{DIR}"));
    }
}
