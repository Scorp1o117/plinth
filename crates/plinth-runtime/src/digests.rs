//! The record of the SHA-256 of model files that Plinth itself computed, bound to the exact file version it hashed.
//!
//! `<library>/derived/.model-digests.json` maps a path to the digest, the size and the modification time the file had when
//! Plinth hashed it; newer entries also keep the file identity and a small byte sample (first, middle and last 64 KiB), so
//! a replacement at the same path or an in-place edit given the old size and time does not answer with the old digest.
//! A copy at another path, a restored backup with an older time or a file changed in place has no entry that fits, and is
//! hashed again.
//!
//! What size and modification time can and cannot tell. The time is kept at the full precision the file system reports
//! (nanoseconds since the epoch; NTFS keeps 100 ns), so a change made within the same millisecond as the hashed version is a
//! different version too. They detect: a file replaced by one of another size, a file written in place (the system moves its
//! time), a copy at another path, a backup restored with its own time. A replacement of the same size and time is caught by
//! the recorded file identity, and an in-place same-size edit given the old time is caught when it touches the sampled first,
//! middle or last 64 KiB (for a small file that is the whole file); a change confined to the unsampled middle of a very large
//! file whose time was deliberately set back is still not detectable from the cache alone. Only reading every byte settles
//! that, and that is what a full hash does when the record no longer fits.
//!
//! An entry written by an earlier version of Plinth has only a time in milliseconds. A millisecond cannot tell the version
//! that was hashed from a later one, so such an entry is not trusted: the file counts as not hashed yet and its content is read
//! again (once, and then recorded with the full time). The same goes for the older `derived/.source-verified.json`, which kept
//! milliseconds too and is no longer read.
//!
//! Who writes it: the importer and the downloader of this crate (they hash every file they bring in), and the engines'
//! `model_digest` when it streams a file itself. A `plinth.manifest.json` that sits next to a file is not a record: it says
//! what a folder was meant to contain, not which version of the file was hashed, so it never stands in for hashing.

use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, IoContext, Result};

/// Where a digest was established.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    /// Streamed by Plinth from the file itself, on demand.
    Local,
    /// Verified when the model was downloaded.
    Download,
    /// Verified when the model was imported.
    Import,
    /// Verified after a binary patch rebuilt the file (the MTP upgrade of a GGUF shard, `plinth_engines::mtp`).
    Patch,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry {
    size: u64,
    /// Modification time in nanoseconds since the epoch. Absent in an entry of an earlier version, which had `mtime_ms` only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mtime_ns: Option<i64>,
    /// An earlier version's millisecond time. Never trusted and never written again: it only says that the entry is old.
    #[serde(default, skip_serializing)]
    #[allow(dead_code)]
    mtime_ms: Option<i64>,
    sha256: String,
    how: Origin,
    /// The volume/file index the file had when it was hashed, when the platform can tell. Optional for records of an
    /// earlier version; a record that carries it no longer answers after the path is replaced by another file, even
    /// when the new file was given the old size and modification time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    file_id: Option<String>,
    /// A sample of the file's bytes (first, middle and last 64 KiB) hashed when it was read, so an in-place edit of the
    /// same size that is given back the old modification time does not answer with the old digest. Optional for records
    /// of an earlier version; the full SHA-256 remains the identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    witness: Option<String>,
}

#[derive(Serialize, Deserialize, Default)]
struct Cache {
    files: BTreeMap<String, Entry>,
}

/// `<library>/derived/.model-digests.json`
pub fn cache_path(root: &Path) -> PathBuf {
    root.join("derived").join(".model-digests.json")
}


/// The key of a path: case-folded, and on Windows with one kind of separator.
pub fn key(p: &Path) -> String {
    let s = p.to_string_lossy().to_lowercase();
    if cfg!(windows) {
        s.replace('/', "\\")
    } else {
        s
    }
}

/// Size and modification time (nanoseconds since the epoch, as precise as the file system keeps it) of a file, as one value to
/// compare. Milliseconds are not enough: two versions written within one millisecond would have the same value.
pub fn stat(p: &Path) -> Option<(u64, i64)> {
    let m = std::fs::metadata(p).ok()?;
    let t = i64::try_from(m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos()).ok()?;
    Some((m.len(), t))
}

/// An OS change indicator that advances on every write, including a same-size in-place edit whose
/// modification time is later restored. It is the NTFS/ReFS change time on Windows and the POSIX
/// inode change time (`ctime`) on Linux filesystems that keep it reliably. `None` means this
/// platform/filesystem cannot guarantee it; callers then fall back to a full content check
/// instead of trusting the cheap sample.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeStamp {
    stamp: (i64, i64),
}

#[cfg(windows)]
pub fn change_stamp(path: &Path) -> Option<ChangeStamp> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::Storage::FileSystem::{FileBasicInfo, GetFileInformationByHandleEx, GetVolumeInformationByHandleW, FILE_BASIC_INFO};

    let file = File::open(path).ok()?;
    let handle = file.as_raw_handle() as HANDLE;
    let mut info: FILE_BASIC_INFO = unsafe { std::mem::zeroed() };
    let ok = unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileBasicInfo,
            &mut info as *mut FILE_BASIC_INFO as *mut core::ffi::c_void,
            std::mem::size_of::<FILE_BASIC_INFO>() as u32,
        )
    };
    if ok == 0 {
        return None;
    }
    let mut name = [0u16; 32];
    let ok = unsafe {
        GetVolumeInformationByHandleW(
            handle,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            name.as_mut_ptr(),
            name.len() as u32,
        )
    };
    if ok == 0 {
        return None;
    }
    let len = name.iter().position(|&c| c == 0).unwrap_or(name.len());
    let fs = String::from_utf16_lossy(&name[..len]).to_ascii_lowercase();
    // ChangeTime is reliably maintained by NTFS and ReFS. FAT/exFAT and unknown filesystems do
    // not promise it (it can alias the writable modification time), so they take the full-hash
    // fallback instead of trusting a value that could be restored with the mtime.
    if fs != "ntfs" && fs != "refs" {
        return None;
    }
    Some(ChangeStamp { stamp: (info.ChangeTime, 0) })
}

#[cfg(target_os = "linux")]
fn coarse_realtime_ns() -> Option<i128> {
    let mut ts: libc::timespec = unsafe { std::mem::zeroed() };
    if unsafe { libc::clock_gettime(libc::CLOCK_REALTIME_COARSE, &mut ts) } != 0 {
        return None;
    }
    Some(i128::from(ts.tv_sec) * 1_000_000_000 + i128::from(ts.tv_nsec))
}

#[cfg(target_os = "linux")]
pub fn change_stamp(path: &Path) -> Option<ChangeStamp> {
    use std::os::unix::fs::MetadataExt;
    use std::os::unix::io::AsRawFd;
    use std::time::{Duration, Instant};

    // A kernel that stamps files from a coarse clock (for example HZ=250, about 4 ms ticks) can
    // give several writes in one tick the same ctime, even with a nonzero nanosecond field. Only
    // answer once the inode's ctime is strictly older than the current coarse realtime tick: any
    // write after that answer then takes a tick whose ctime differs from this stamp. Wait out the
    // current tick, bounded; if the stamp cannot be proven settled, return `None` so callers fall
    // back to hashing the whole file.
    let deadline = Instant::now() + Duration::from_millis(100);
    loop {
        let file = File::open(path).ok()?;
        let meta = file.metadata().ok()?;
        if !meta.file_type().is_file() {
            return None;
        }
        let mut st: libc::statfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstatfs(file.as_raw_fd(), &mut st) } != 0 {
            return None;
        }
        let stamp = linux_change_stamp(st.f_type as u64, meta.ctime(), meta.ctime_nsec())?;
        let Some(now) = coarse_realtime_ns() else { return None };
        let stamp_ns = i128::from(stamp.stamp.0) * 1_000_000_000 + i128::from(stamp.stamp.1);
        if stamp_ns < now {
            return Some(stamp);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Linux's reliable change stamp from the filesystem magic and the inode ctime. The magic alone
/// is not enough: `0xEF53` also names ext2/ext3, and ext4 with 128-byte inodes has no extra
/// timestamp fields either; those filesystems keep whole-second ctime values, so several writes
/// within one second can share the same `(ctime, 0)`. A nonzero subsecond field is proof that the
/// filesystem stores subsecond timestamps; without it (or with an invalid value) this returns
/// `None`, and callers fall back to reading and hashing the whole file. Network/FUSE/FAT-like
/// filesystems are not in the local allowlist and also take the full-hash fallback.
fn linux_change_stamp(fs: u64, ctime: i64, ctime_nsec: i64) -> Option<ChangeStamp> {
    const EXT4_SUPER_MAGIC: u64 = 0x0000_EF53;
    const XFS_SUPER_MAGIC: u64 = 0x5846_5342;
    const BTRFS_SUPER_MAGIC: u64 = 0x9123_683E;
    const TMPFS_MAGIC: u64 = 0x0102_1994;
    const RAMFS_MAGIC: u64 = 0x8584_58F6;
    const OVERLAYFS_SUPER_MAGIC: u64 = 0x794C_7630;
    const F2FS_SUPER_MAGIC: u64 = 0xF2F5_2010;
    if !matches!(
        fs,
        EXT4_SUPER_MAGIC | XFS_SUPER_MAGIC | BTRFS_SUPER_MAGIC | TMPFS_MAGIC | RAMFS_MAGIC | OVERLAYFS_SUPER_MAGIC | F2FS_SUPER_MAGIC
    ) {
        return None;
    }
    if !(1..1_000_000_000).contains(&ctime_nsec) {
        return None;
    }
    Some(ChangeStamp { stamp: (ctime, ctime_nsec) })
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn change_stamp(_path: &Path) -> Option<ChangeStamp> {
    None
}

fn load(root: &Path) -> Cache {
    std::fs::read(cache_path(root)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// A SHA-256 as 64 lowercase hex digits.
pub fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()) && s == s.to_ascii_lowercase()
}

/// The entry that is valid for the file as it is now: the same size and the same modification time to the nanosecond. An entry
/// with a millisecond time only (an earlier version's) is never valid, see the module notes.
fn current_file_id(path: &Path) -> Option<String> {
    crate::filelock::identity_of(path).ok().map(|id| id.token())
}

const WITNESS_CHUNK: u64 = 64 << 10;

/// A SHA-256 over the file's size and its first, middle and last 64 KiB (the whole file when it is small). Used by the
/// digest record and by callers that must notice a file changed in place between two steps without re-reading it whole.
pub fn witness(path: &Path) -> Option<String> {
    file_witness(path)
}

fn file_witness(path: &Path) -> Option<String> {
    use sha2::{Digest, Sha256};
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let mut h = Sha256::new();
    h.update(len.to_le_bytes());
    let ranges = [
        (0u64, len.min(WITNESS_CHUNK)),
        (len / 2, len.saturating_sub(len / 2).min(WITNESS_CHUNK)),
        (len.saturating_sub(WITNESS_CHUNK), len.min(WITNESS_CHUNK)),
    ];
    for (at, n) in ranges {
        f.seek(SeekFrom::Start(at)).ok()?;
        let mut buf = vec![0u8; n as usize];
        f.read_exact(&mut buf).ok()?;
        h.update(&buf);
    }
    Some(hex::encode(h.finalize()))
}

fn valid_entry(cache: &Cache, path: &Path) -> Option<Entry> {
    let (size, mtime) = stat(path)?;
    let e = cache.files.get(&key(path))?;
    if e.size != size || e.mtime_ns != Some(mtime) || !is_sha256(&e.sha256) {
        return None;
    }
    if let Some(expected) = &e.file_id {
        if current_file_id(path).as_deref() != Some(expected.as_str()) {
            return None;
        }
    }
    if let Some(expected) = &e.witness {
        if file_witness(path).as_deref() != Some(expected.as_str()) {
            return None;
        }
    }
    Some(e.clone())
}

/// The digest Plinth recorded for this file, when the file is still the version that was hashed (same size and modification
/// time, to the nanosecond). Reads no file contents.
pub fn recorded(root: &Path, path: &Path) -> Option<String> {
    valid_entry(&load(root), path).map(|e| e.sha256)
}

/// How the recorded digest of this file was established, when it applies to the file as it is now.
pub fn origin(root: &Path, path: &Path) -> Option<Origin> {
    valid_entry(&load(root), path).map(|e| e.how)
}

/// Remembers the digest of the file as it was when it was hashed: `at` is its size and modification time read before the
/// bytes were. Nothing is recorded when the file is not that version any more.
pub fn record_at(root: &Path, path: &Path, sha256: &str, how: Origin, at: (u64, i64)) -> Result<()> {
    let witness = file_witness(path);
    if !is_sha256(sha256) || stat(path) != Some(at) {
        return Err(Error::InvalidRequest(format!("{} changed while it was being hashed, so its digest is not recorded", path.display())));
    }
    let mut cache = load(root);
    // entries of an earlier version (a time in milliseconds only) are not trusted and are not carried over
    cache.files.retain(|_, e| e.mtime_ns.is_some());
    cache.files.insert(
        key(path),
        Entry { size: at.0, mtime_ns: Some(at.1), mtime_ms: None, sha256: sha256.to_string(), how, file_id: current_file_id(path), witness },
    );
    let cp = cache_path(root);
    if let Some(p) = cp.parent() {
        std::fs::create_dir_all(p).at(p)?;
    }
    let tmp = cp.with_extension(format!("json.{}.tmp", std::process::id()));
    std::fs::write(&tmp, serde_json::to_vec_pretty(&cache).map_err(|source| Error::Json { path: cp.clone(), source })?).at(&tmp)?;
    std::fs::rename(&tmp, &cp).at(&cp)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    const SHA_A: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    #[test]
    fn a_digest_answers_for_the_version_that_was_hashed_and_for_no_other() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("m.gguf");
        std::fs::write(&f, b"abc").unwrap();
        let at = stat(&f).unwrap();
        record_at(t.path(), &f, SHA_A, Origin::Import, at).unwrap();
        assert_eq!(recorded(t.path(), &f).as_deref(), Some(SHA_A));
        assert_eq!(origin(t.path(), &f), Some(Origin::Import));
        // a copy at another path has no record, whatever its time
        let copy = t.path().join("copy.gguf");
        std::fs::copy(&f, &copy).unwrap();
        assert_eq!(recorded(t.path(), &copy), None);
        // the same path with another modification time (a backup restored, an edit) has none either
        std::fs::File::options().write(true).open(&f).unwrap().set_modified(SystemTime::now() - Duration::from_secs(3600)).unwrap();
        assert_eq!(recorded(t.path(), &f), None);
    }

    #[test]
    fn a_change_within_the_same_millisecond_is_a_different_version() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("m.gguf");
        std::fs::write(&f, b"abc").unwrap();
        let ms = |n: u64| SystemTime::UNIX_EPOCH + Duration::from_millis(1_700_000_000_000 + n);
        let set = |at: SystemTime| std::fs::File::options().write(true).open(&f).unwrap().set_modified(at).unwrap();
        set(ms(0));
        let at = stat(&f).unwrap();
        record_at(t.path(), &f, SHA_A, Origin::Local, at).unwrap();
        assert_eq!(recorded(t.path(), &f).as_deref(), Some(SHA_A));
        // 300 microseconds later: the same millisecond, the same size
        set(ms(0) + Duration::from_micros(300));
        let later = stat(&f).unwrap();
        assert_eq!(later.1 / 1_000_000, at.1 / 1_000_000, "the two times differ below the millisecond only");
        assert_ne!(later, at, "the stored time has more than milliseconds");
        assert_eq!(recorded(t.path(), &f), None);
        assert_eq!(origin(t.path(), &f), None);
        // and a record made for the later version answers for it, and not for the earlier one
        record_at(t.path(), &f, SHA_A, Origin::Local, later).unwrap();
        assert_eq!(recorded(t.path(), &f).as_deref(), Some(SHA_A));
        set(ms(0));
        assert_eq!(recorded(t.path(), &f), None);
    }

    #[test]
    fn an_entry_of_an_earlier_version_with_a_time_in_milliseconds_only_is_not_trusted() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("m.gguf");
        std::fs::write(&f, b"abc").unwrap();
        let (size, ns) = stat(&f).unwrap();
        // the file as the earlier version wrote it: the right size, the right time to the millisecond
        let old = serde_json::json!({ "files": { key(&f): { "size": size, "mtime_ms": ns / 1_000_000, "sha256": SHA_A, "how": "import" } } });
        std::fs::create_dir_all(cache_path(t.path()).parent().unwrap()).unwrap();
        std::fs::write(cache_path(t.path()), serde_json::to_vec(&old).unwrap()).unwrap();
        assert_eq!(recorded(t.path(), &f), None, "the file is treated as not hashed, so its content is read again");
        assert_eq!(origin(t.path(), &f), None);
        // hashing it again records it with the full time, and the old entries of other files are not carried along
        let other = t.path().join("other.gguf");
        std::fs::write(&other, b"xyz").unwrap();
        let olds = serde_json::json!({ "files": { key(&f): { "size": size, "mtime_ms": ns / 1_000_000, "sha256": SHA_A, "how": "import" }, key(&other): { "size": 3, "mtime_ms": 1, "sha256": SHA_A, "how": "local" } } });
        std::fs::write(cache_path(t.path()), serde_json::to_vec(&olds).unwrap()).unwrap();
        record_at(t.path(), &f, SHA_A, Origin::Local, stat(&f).unwrap()).unwrap();
        assert_eq!(recorded(t.path(), &f).as_deref(), Some(SHA_A));
        assert_eq!(recorded(t.path(), &other), None);
        let text = std::fs::read_to_string(cache_path(t.path())).unwrap();
        assert!(text.contains("mtime_ns") && !text.contains("mtime_ms"), "{text}");
    }

    #[test]
    fn a_replacement_with_the_same_size_and_time_at_the_same_path_does_not_reuse_the_record() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("m.gguf");
        std::fs::write(&f, b"abc").unwrap();
        let old_time = std::fs::metadata(&f).unwrap().modified().unwrap();
        record_at(t.path(), &f, SHA_A, Origin::Local, stat(&f).unwrap()).unwrap();
        assert_eq!(recorded(t.path(), &f).as_deref(), Some(SHA_A));
        // another file of the same size takes the same path and is given the old time: a path/size/time cache alone would
        // answer with the old digest; the recorded volume/file identity no longer fits.
        let other = t.path().join("other.gguf");
        std::fs::write(&other, b"xyz").unwrap();
        std::fs::File::options().write(true).open(&other).unwrap().set_modified(old_time).unwrap();
        std::fs::rename(&other, &f).unwrap();
        assert_eq!(recorded(t.path(), &f), None, "the old digest does not answer for the replacement file");
        // a legacy record without a file id is still read when its size and time fit (existing caches are not thrown away)
        let legacy = serde_json::json!({ "files": { key(&f): { "size": 3, "mtime_ns": stat(&f).unwrap().1, "sha256": SHA_A, "how": "local" } } });
        std::fs::create_dir_all(cache_path(t.path()).parent().unwrap()).unwrap();
        std::fs::write(cache_path(t.path()), serde_json::to_vec(&legacy).unwrap()).unwrap();
        assert_eq!(recorded(t.path(), &f).as_deref(), Some(SHA_A));
    }

    /// Linux kernels stamp files from a coarse clock (WSL2 HZ=250: about 4 ms ticks), so a
    /// just-written ctime can equal the current tick. The production stamp must wait for the
    /// tick to pass before answering, so any later write takes a different ctime.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_linux_change_stamp_is_strictly_older_than_the_current_coarse_tick() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("settled-ctime.bin");
        let mut checked = 0;
        let coarse_now_ns = || {
            let mut ts: libc::timespec = unsafe { std::mem::zeroed() };
            assert_eq!(unsafe { libc::clock_gettime(libc::CLOCK_REALTIME_COARSE, &mut ts) }, 0);
            i128::from(ts.tv_sec) * 1_000_000_000 + i128::from(ts.tv_nsec)
        };
        for i in 0..10u8 {
            std::fs::write(&f, vec![i; 4096]).unwrap();
            let Some(stamp) = change_stamp(&f) else { continue };
            let stamp_ns = i128::from(stamp.stamp.0) * 1_000_000_000 + i128::from(stamp.stamp.1);
            let now = coarse_now_ns();
            assert!(stamp_ns < now, "attempt {i}: the change stamp must be older than the current coarse tick so a later write cannot share it");
            checked += 1;
        }
        if checked == 0 {
            eprintln!("filesystem exposes no change stamp; the full-hash fallback covers it");
        }
    }

    #[test]
    fn a_coarse_timestamp_is_not_a_reliable_change_stamp() {
        const EXT: u64 = 0xEF53;
        assert!(linux_change_stamp(EXT, 1_700_000_000, 0).is_none(), "ext2/ext3 and 128-byte-inode ext4 ctime has only whole seconds");
        assert!(linux_change_stamp(EXT, 1_700_000_000, 123_456_789).is_some(), "a subsecond ctime is stored and usable");
        assert!(linux_change_stamp(0x5846_5342, 1_700_000_000, 0).is_none(), "any whole-second timestamp takes the full-hash fallback");
        assert!(linux_change_stamp(0xDEAD_BEEF, 1_700_000_000, 123).is_none(), "an unlisted filesystem still takes the full-hash fallback");
        assert!(linux_change_stamp(EXT, 1_700_000_000, 1_000_000_000).is_none(), "an invalid nanosecond field is never trusted");
    }

    /// Run inside a real whole-second filesystem (WSL ext2/ext3/128-byte-inode ext4 loop image)
    /// by pointing `PLINTH_TEST_COARSE_FS_DIR` at its private mount root: the production function
    /// must refuse to trust its ctime and take the full-hash fallback.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_coarse_filesystem_takes_the_full_hash_fallback() {
        let Some(dir) = std::env::var_os("PLINTH_TEST_COARSE_FS_DIR") else { return };
        let p = PathBuf::from(dir).join(format!("coarse-stamp-probe-{}.bin", std::process::id()));
        std::fs::write(&p, b"probe").unwrap();
        let stamp = change_stamp(&p);
        let _ = std::fs::remove_file(&p);
        assert!(stamp.is_none(), "a filesystem with only whole-second ctime must not be trusted as a change indicator");
    }

    #[test]
    fn nothing_is_recorded_for_a_file_that_changed_while_it_was_hashed_or_for_a_digest_that_is_not_one() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("m.gguf");
        std::fs::write(&f, b"abc").unwrap();
        let at = stat(&f).unwrap();
        std::fs::write(&f, b"abcd").unwrap();
        assert!(record_at(t.path(), &f, SHA_A, Origin::Download, at).is_err());
        let at = stat(&f).unwrap();
        assert!(record_at(t.path(), &f, "not a digest", Origin::Download, at).is_err());
        assert!(!cache_path(t.path()).exists());
    }
}
