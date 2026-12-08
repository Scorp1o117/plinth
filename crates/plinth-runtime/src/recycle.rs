//! The Windows Recycle Bin, for the files a model's import recorded outside the library.
//!
//! A file is only ever **moved to the Recycle Bin**, never deleted: the shell's `SHFileOperationW` with `FOF_ALLOWUNDO`
//! and no dialog (`FOF_NO_UI`). Before that, every reason the shell would fall back to a permanent delete is checked
//! and refused with a sentence the person can act on: a drive without a Recycle Bin (a network share, a CD), the bin
//! turned off for the drive (`NukeOnDelete`) or by policy (`NoRecycleFiles`), and a path the old shell API cannot take.
//!
//! The operation is one file at a time, so a refusal names the file it could not take and stops: nothing else is
//! touched, and nothing is deleted for good.

use std::path::{Path, PathBuf};

/// Moves one file to the Recycle Bin. `Err` is why it could not be done; the file is then still where it was.
pub trait Recycler: Send + Sync {
    fn recycle(&self, path: &Path) -> Result<(), String>;
}

/// The real Recycle Bin of this PC.
#[derive(Debug, Default, Clone, Copy)]
pub struct RecycleBin;

impl Recycler for RecycleBin {
    fn recycle(&self, path: &Path) -> Result<(), String> {
        platform::recycle(path)
    }
}

/// The files of a model's sources that cannot go to the Recycle Bin, with the reason, before anything is moved.
/// Used by the preview so the screen can say it first instead of failing in the middle of a removal.
pub fn check(paths: &[PathBuf]) -> Result<(), (PathBuf, String)> {
    for p in paths {
        if let Err(reason) = platform::check(p) {
            return Err((p.clone(), reason));
        }
    }
    Ok(())
}

#[cfg(windows)]
mod platform {
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};

    use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetVolumeNameForVolumeMountPointW};
    use windows_sys::Win32::UI::Shell::{SHFileOperationW, SHFILEOPSTRUCTW, FOF_ALLOWUNDO, FOF_NO_UI, FO_DELETE};

    // GetDriveTypeW answers: 0 unknown, 1 no root directory, 2 removable, 3 fixed, 4 remote, 5 CD-ROM, 6 RAM disk.
    const DRIVE_REMOVABLE: u32 = 2;
    const DRIVE_FIXED: u32 = 3;

    fn wide(p: &Path) -> Vec<u16> {
        p.as_os_str().encode_wide().collect()
    }

    fn nul(p: &[u16]) -> Vec<u16> {
        p.iter().copied().chain(std::iter::once(0)).collect()
    }

    /// The volume root of a path (`D:\`), or the reason a path has none this API can use.
    fn volume_root(path: &Path) -> Result<PathBuf, String> {
        let s = path.to_string_lossy();
        let bytes = s.as_bytes();
        if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
            return Ok(PathBuf::from(format!("{}:\\", (bytes[0] as char).to_ascii_uppercase())));
        }
        Err("this is not a file on a drive with a Recycle Bin (a network path has none)".into())
    }

    /// A per-user switch Windows reads: `NoRecycleFiles` turns the bin off for every drive.
    fn policy_off() -> bool {
        use winreg::enums::HKEY_CURRENT_USER;
        use winreg::RegKey;
        RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey("Software\\Microsoft\\Windows\\CurrentVersion\\Policies\\Explorer")
            .ok()
            .and_then(|k| k.get_value::<u32, _>("NoRecycleFiles").ok())
            .is_some_and(|v| v == 1)
    }

    /// A per-volume switch: `NukeOnDelete = 1` means "do not move files on this drive to the Recycle Bin".
    fn volume_off(root: &Path) -> bool {
        use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};
        use winreg::RegKey;
        let mut buf = vec![0u16; 128];
        let mount = nul(&wide(root));
        let ok = unsafe { GetVolumeNameForVolumeMountPointW(mount.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
        if ok == 0 {
            return false; // no name to look up: the shell call below is the check
        }
        let len = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
        let name = String::from_utf16_lossy(&buf[..len]);
        let key = format!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\BitBucket\\Volume\\{name}");
        RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey_with_flags(key, KEY_READ)
            .ok()
            .and_then(|k| k.get_value::<u32, _>("NukeOnDelete").ok())
            .is_some_and(|v| v == 1)
    }

    /// Everything that would make `SHFileOperationW` delete the file for good instead of recycling it.
    pub(super) fn check(path: &Path) -> Result<(), String> {
        let meta = std::fs::symlink_metadata(path).map_err(|e| format!("it cannot be read: {e}"))?;
        if !meta.is_file() {
            return Err("it is not a regular file".into());
        }
        let root = volume_root(path)?;
        let drive = nul(&wide(&root));
        let kind = unsafe { GetDriveTypeW(drive.as_ptr()) };
        if kind != DRIVE_FIXED && kind != DRIVE_REMOVABLE {
            return Err("this drive has no Recycle Bin (a network share or a CD has none)".into());
        }
        if policy_off() {
            return Err("the Recycle Bin is turned off by a Windows policy".into());
        }
        if volume_off(&root) {
            return Err("the Recycle Bin is turned off for this drive in Windows".into());
        }
        // SHFileOperationW is the old shell API: it does not take the `\\?\` prefix or a path over MAX_PATH.
        if path.to_string_lossy().contains(r"\\?\") {
            return Err("its path is in the long-path form the Recycle Bin cannot take".into());
        }
        if path.as_os_str().len() > 259 {
            return Err("its path is longer than 259 characters, which the Recycle Bin cannot take".into());
        }
        Ok(())
    }

    fn words(code: i32) -> String {
        match code {
            0x78 => "access was denied".into(),
            0x7A => "a program is using it".into(),
            0x7C => "the path is not valid for the Recycle Bin".into(),
            0x75 => "the shell cancelled it".into(),
            other => format!("the Windows shell refused it (error 0x{other:02X})"),
        }
    }

    pub(super) fn recycle(path: &Path) -> Result<(), String> {
        check(path)?;
        let from = wide(path);
        let mut from: Vec<u16> = from.iter().copied().chain([0u16, 0u16]).collect();
        let mut op = SHFILEOPSTRUCTW {
            hwnd: std::ptr::null_mut(),
            wFunc: FO_DELETE,
            pFrom: from.as_ptr(),
            pTo: std::ptr::null(),
            fFlags: (FOF_ALLOWUNDO | FOF_NO_UI) as u16,
            fAnyOperationsAborted: 0,
            hNameMappings: std::ptr::null_mut(),
            lpszProgressTitle: std::ptr::null(),
        };
        // SAFETY: `from` is a double-NUL-terminated wide path that outlives the call, and `op` is a valid, fully
        // initialised SHFILEOPSTRUCTW pointing at it.
        let code = unsafe { SHFileOperationW(&mut op) };
        // the buffer is only read by the call; keep it alive until here
        from.shrink_to_fit();
        if code != 0 {
            return Err(words(code));
        }
        if op.fAnyOperationsAborted != 0 {
            return Err("the shell stopped it before the file was moved".into());
        }
        if std::fs::symlink_metadata(path).is_ok() {
            return Err("the file is still there after the shell said it moved it".into());
        }
        Ok(())
    }
}

#[cfg(not(windows))]
mod platform {
    use std::path::Path;

    pub(super) fn check(_path: &Path) -> Result<(), String> {
        Err("the Recycle Bin exists on Windows only".into())
    }

    pub(super) fn recycle(_path: &Path) -> Result<(), String> {
        Err("the Recycle Bin exists on Windows only".into())
    }
}
