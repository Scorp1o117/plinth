//! Recycle model source files through the Windows Shell's recycle-only operation.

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
