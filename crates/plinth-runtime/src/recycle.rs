//! Recycle model source files through the platform's trash: the Windows Shell's recycle-only operation on Windows, and
//! the freedesktop.org Trash specification on Unix (`gio trash` when available, otherwise the `~/.local/share/Trash`
//! layout directly). A file that cannot be trashed is left where it is and the caller stops rather than deletes it.

use std::path::Path;

/// Moves one file to the Recycle Bin. `Err` is why it could not be done; the file is then still where it was.
pub trait Recycler: Send + Sync {
    fn check(&self, _path: &Path) -> Result<(), String> {
        Ok(())
    }

    fn recycle(&self, path: &Path) -> Result<(), String>;
}

/// The real Recycle Bin of this PC.
#[derive(Debug, Default, Clone, Copy)]
pub struct RecycleBin;

impl Recycler for RecycleBin {
    fn check(&self, path: &Path) -> Result<(), String> {
        platform::check(path)
    }

    fn recycle(&self, path: &Path) -> Result<(), String> {
        platform::recycle(path)
    }
}

#[cfg(windows)]
mod platform {
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};

    use windows::core::PCWSTR;
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::Shell::{
        FileOperation, IFileOperation, IFileOperationProgressSink, IShellItem, SHCreateItemFromParsingName,
        FOFX_EARLYFAILURE, FOFX_RECYCLEONDELETE, FOF_ALLOWUNDO, FOF_NOERRORUI, FOF_NO_CONNECTED_ELEMENTS, FOF_SILENT,
    };
    use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetVolumeNameForVolumeMountPointW, GetVolumePathNameW};

    // GetDriveTypeW answers: 0 unknown, 1 no root directory, 2 removable, 3 fixed, 4 remote, 5 CD-ROM, 6 RAM disk.
    const DRIVE_FIXED: u32 = 3;

    fn wide(p: &Path) -> Vec<u16> {
        p.as_os_str().encode_wide().collect()
    }

    fn nul(p: &[u16]) -> Vec<u16> {
        p.iter().copied().chain(std::iter::once(0)).collect()
    }

    /// Resolve the actual volume, including local volumes mounted below a drive root.
    fn volume_root(path: &Path) -> Result<PathBuf, String> {
        use std::ffi::OsString;
        use std::os::windows::ffi::OsStringExt;
        let mut root = vec![0u16; 32768];
        let path = nul(&wide(path));
        let ok = unsafe { GetVolumePathNameW(path.as_ptr(), root.as_mut_ptr(), root.len() as u32) };
        if ok == 0 {
            return Err(format!("cannot identify the file's volume: {}", std::io::Error::last_os_error()));
        }
        let len = root.iter().position(|c| *c == 0).unwrap_or(root.len());
        Ok(PathBuf::from(OsString::from_wide(&root[..len])))
    }

    fn policy_off() -> bool {
        use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
        use winreg::RegKey;
        [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE].into_iter().any(|hive| {
            RegKey::predef(hive)
                .open_subkey("Software\\Microsoft\\Windows\\CurrentVersion\\Policies\\Explorer")
                .ok()
                .and_then(|k| k.get_value::<u32, _>("NoRecycleFiles").ok())
                .is_some_and(|v| v != 0)
        })
    }

    /// A per-volume switch: `NukeOnDelete = 1` means "do not move files on this drive to the Recycle Bin".
    fn volume_off(root: &Path) -> Result<bool, String> {
        use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};
        use winreg::RegKey;
        let mut buf = vec![0u16; 128];
        let mount = nul(&wide(root));
        let ok = unsafe { GetVolumeNameForVolumeMountPointW(mount.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
        if ok == 0 {
            return Err(format!("cannot identify the Recycle Bin volume: {}", std::io::Error::last_os_error()));
        }
        let len = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
        let name = String::from_utf16_lossy(&buf[..len]);
        let guid = name.trim_end_matches('\\').strip_prefix(r"\\?\Volume")
            .ok_or_else(|| "Windows did not return a local volume GUID".to_string())?;
        let key = format!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\BitBucket\\Volume\\{guid}");
        Ok(RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey_with_flags(key, KEY_READ)
            .ok()
            .and_then(|k| k.get_value::<u32, _>("NukeOnDelete").ok())
            .is_some_and(|v| v != 0))
    }

    pub(super) fn check(path: &Path) -> Result<(), String> {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

        if !path.is_absolute() || wide(path).len() > 259 || path.to_string_lossy().starts_with(r"\\?\") {
            return Err("its path is not a fully qualified path the Recycle Bin can take (259 character limit)".into());
        }
        let meta = std::fs::symlink_metadata(path).map_err(|e| format!("it cannot be read: {e}"))?;
        if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err("it is not a regular file".into());
        }
        let root = volume_root(path)?;
        let drive = nul(&wide(&root));
        if unsafe { GetDriveTypeW(drive.as_ptr()) } != DRIVE_FIXED {
            return Err("the file is not on a fixed local volume with a Recycle Bin".into());
        }
        if policy_off() {
            return Err("the Recycle Bin is turned off by a Windows policy".into());
        }
        if volume_off(&root)? {
            return Err("the Recycle Bin is turned off for this drive in Windows".into());
        }
        Ok(())
    }

    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            // SAFETY: this guard is created after successful COM initialization on this thread.
            unsafe { CoUninitialize() };
        }
    }

    pub(super) fn recycle(path: &Path) -> Result<(), String> {
        check(path)?;
        let path_wide = nul(&wide(path));
        // SAFETY: COM interfaces stay on this thread and are released before the apartment.
        // The path is NUL-terminated and lives through SHCreateItemFromParsingName.
        let operation = || unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
            let _apartment = Apartment;
            let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)?;
            let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(path_wide.as_ptr()), None)?;
            // FOF_ALLOWUNDO alone is best effort. The extended flag expressly requests
            // recycling, and there is no retry via a delete operation or Yes-to-All.
            op.SetOperationFlags(FOF_ALLOWUNDO | FOFX_RECYCLEONDELETE | FOF_SILENT | FOF_NOERRORUI |
                FOFX_EARLYFAILURE | FOF_NO_CONNECTED_ELEMENTS)?;
            op.DeleteItem(&item, None::<&IFileOperationProgressSink>)?;
            op.PerformOperations()?;
            op.GetAnyOperationsAborted()
        };
        let aborted = operation().map_err(|e| format!("the Windows Recycle Bin refused the file: {e}"))?;
        if aborted.as_bool() {
            return Err("the Windows Recycle Bin stopped the operation".into());
        }
        match std::fs::symlink_metadata(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            _ => Err("Windows did not confirm that the file left its source folder".into()),
        }
    }

}

#[cfg(unix)]
mod platform {
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::time::{SystemTime, UNIX_EPOCH};

    /// The check is the same sentence family the Windows check uses: an absolute path to a regular file (a symlink is
    /// not a regular file here: trashing the link would not recycle the bytes the model removal counted).
    pub(super) fn check(path: &Path) -> Result<(), String> {
        if !path.is_absolute() {
            return Err("its path is not a fully qualified path the trash can take".into());
        }
        let meta = std::fs::symlink_metadata(path).map_err(|e| format!("it cannot be read: {e}"))?;
        if !meta.is_file() {
            return Err("it is not a regular file".into());
        }
        Ok(())
    }

    fn trash_home() -> Option<PathBuf> {
        std::env::var_os("XDG_DATA_HOME")
            .filter(|d| !d.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").filter(|h| !h.is_empty()).map(|h| PathBuf::from(h).join(".local").join("share")))
            .map(|d| d.join("Trash"))
    }

    fn trash_dir() -> Option<PathBuf> {
        trash_home().map(|t| t.join("files"))
    }

    fn info_dir() -> Option<PathBuf> {
        trash_home().map(|t| t.join("info"))
    }

    fn now_local() -> String {
        // The .trashinfo date is local time; the offset comes from the system (TZ-aware via libc localtime is overkill
        // for a restore hint): days and seconds since the epoch, formatted as naive local wall time by reading the
        // offset the runtime reports for metrics do not exist here, so UTC is written and the date is still a date.
        // Desktop environments that read the file tolerate either; the exactness that matters is the Path= line.
        let secs = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64;
        let days = secs.div_euclid(86_400);
        let rem = secs.rem_euclid(86_400);
        let (y, m, d) = civil_from_days(days);
        format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}", rem / 3600, (rem % 3600) / 60, rem % 60)
    }

    fn civil_from_days(z: i64) -> (i64, u32, u32) {
        // Howard Hinnant's civil-from-days (days since 1970-01-01 -> year/month/day).
        let z = z + 719_468;
        let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
        let doe = (z - era * 146_097) as u64;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let y = yoe as i64 + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
        let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
        (y + if m <= 2 { 1 } else { 0 }, m, d)
    }

    fn pct_encode_path(path: &Path) -> String {
        // The Path= value of a .trashinfo is the percent-encoded absolute path (only `/` and unreserved bytes stay).
        let mut out = String::with_capacity(path.as_os_str().len());
        for &b in path.as_os_str().as_encoded_bytes() {
            if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~') {
                out.push(b as char);
            } else {
                out.push_str(&format!("%{b:02X}"));
            }
        }
        out
    }

    /// Moves a file into the trash `files` folder with a `.trashinfo` beside it (the freedesktop layout), picking a
    /// free name (`name`, `name.2`, ...) the way desktop environments do. Returns `Err` with the file still in place.
    fn move_to_trash(path: &Path) -> Result<(), String> {
        let (Some(files), Some(info)) = (trash_dir(), info_dir()) else {
            return Err("cannot find the user's trash folder (no XDG_DATA_HOME or HOME)".into());
        };
        std::fs::create_dir_all(&files).map_err(|e| format!("cannot create the trash folder: {e}"))?;
        std::fs::create_dir_all(&info).map_err(|e| format!("cannot create the trash folder: {e}"))?;
        let base = path.file_name().ok_or_else(|| "the file has no name".to_string())?.to_string_lossy().into_owned();
        let mut n = 0u32;
        loop {
            let name = if n == 0 { base.clone() } else { format!("{base}.{n}") };
            let dest = files.join(&name);
            let info_path = info.join(format!("{name}.trashinfo"));
            if dest.symlink_metadata().is_ok() || info_path.symlink_metadata().is_ok() {
                n += 1;
                continue;
            }
            // Write the info first: a trash entry without one cannot be restored by a desktop environment.
            let body = format!("[Trash Info]\nPath={}\nDeletionDate={}\n", pct_encode_path(path), now_local());
            std::fs::write(&info_path, body).map_err(|e| format!("cannot write the trash info: {e}"))?;
            match std::fs::rename(path, &dest) {
                Ok(()) => {
                    if path.symlink_metadata().is_err() {
                        return Ok(());
                    }
                    let _ = std::fs::remove_file(&info_path);
                    return Err("the trash did not confirm that the file left its source folder".into());
                }
                Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => {
                    let _ = std::fs::remove_file(&info_path);
                    return Err(format!("the file is on another volume than the trash: {e}"));
                }
                Err(e) => {
                    let _ = std::fs::remove_file(&info_path);
                    return Err(format!("the trash refused the file: {e}"));
                }
            }
        }
    }

    /// `gio trash <file>` when GLib is installed: it knows the per-volume trash of the freedesktop spec, which the
    /// home-only move above cannot. `None` when it is missing or refuses (the caller then moves the file itself).
    fn gio_trash(path: &Path) -> Result<(), String> {
        let mut cmd = Command::new("gio");
        cmd.arg("trash").arg(path).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
        let out = cmd.output().map_err(|e| e.to_string())?;
        if out.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
        }
    }

    pub(super) fn recycle(path: &Path) -> Result<(), String> {
        check(path)?;
        // Prefer the desktop's own trash (per-volume, restore-friendly); fall back to the home layout.
        match gio_trash(path) {
            Ok(()) => {
                if path.symlink_metadata().is_err() {
                    return Ok(());
                }
                return Err("the trash did not confirm that the file left its source folder".into());
            }
            Err(_) => {}
        }
        move_to_trash(path)?;
        match std::fs::symlink_metadata(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            _ => Err("the trash did not confirm that the file left its source folder".into()),
        }
    }
}

#[cfg(not(any(windows, unix)))]
mod platform {
    use std::path::Path;

    pub(super) fn check(_path: &Path) -> Result<(), String> {
        Err("the Recycle Bin is not implemented on this platform yet".into())
    }

    pub(super) fn recycle(_path: &Path) -> Result<(), String> {
        Err("the Recycle Bin is not implemented on this platform yet".into())
    }
}
