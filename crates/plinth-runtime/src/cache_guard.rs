//! Cache-path protection shared by engine asset prechecks and the runtime downloader.
//!
//! A pinned asset cache entry is only reused or replaced after its metadata and file identity are confirmed.
//! Links, unknown reparse points, unreadable metadata and directories are `Protected`: they are never opened,
//! removed, followed or overwritten. Known Cloud Files tags are metadata-only when local; an online placeholder
//! is `CloudRemote` and is only opened for verification when the caller explicitly allows it (after the engine's
//! budget and space gate). Publication is an atomic no-replace rename; an existing corrupt cache entry is moved
//! aside only when its captured identity still matches, and is restored when the new file cannot be committed.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use sha2::{Digest, Sha256};

use crate::error::{Error, Result};
use crate::filelock::{file_identity, FileIdentity};

/// Windows `FILE_ATTRIBUTE_REPARSE_POINT`.
pub const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
/// Cloud Files residency flags: a known Cloud Files entry with any of these attributes may fetch its
/// content from the provider when its bytes are opened or read.
const FILE_ATTRIBUTE_OFFLINE: u32 = 0x0000_1000;
const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x0004_0000;
const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;
const FILE_ATTRIBUTE_REMOTE_MASK: u32 =
    FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_RECALL_ON_OPEN | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;
/// Windows `FILE_FLAG_OPEN_NO_RECALL`, `FILE_FLAG_OPEN_REPARSE_POINT`, `FILE_FLAG_BACKUP_SEMANTICS`.
const FILE_FLAG_OPEN_NO_RECALL: u32 = 0x0010_0000;
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
/// Windows `FILE_READ_ATTRIBUTES`.
const FILE_READ_ATTRIBUTES: u32 = 0x0080;
/// Windows `IO_REPARSE_TAG_NAME_SURROGATE`: bit 29 set for junctions and symbolic links.
const IO_REPARSE_TAG_NAME_SURROGATE: u32 = 0x2000_0000;
/// Windows `IO_REPARSE_TAG_CLOUD` (`0x9000001A`), `IO_REPARSE_TAG_ONEDRIVE` (`0x80000021`).
const IO_REPARSE_TAG_CLOUD: u32 = 0x9000_001A;
const IO_REPARSE_TAG_CLOUD_MASK: u32 = 0xFFFF_0FFF;
const IO_REPARSE_TAG_ONEDRIVE: u32 = 0x8000_0021;

const SETTLE: Duration = Duration::from_secs(5);
const PAUSE: Duration = Duration::from_millis(100);

/// Whether `tag` is one of the Cloud Files tags this module knows not to redirect a path.
fn is_cloud_files_tag(tag: u32) -> bool {
    tag & IO_REPARSE_TAG_NAME_SURROGATE == 0
        && (tag == IO_REPARSE_TAG_ONEDRIVE || tag & IO_REPARSE_TAG_CLOUD_MASK == IO_REPARSE_TAG_CLOUD)
}

/// Whether an entry with `attributes` and `tag` must be treated as a path link because it redirects
/// path resolution or its kind cannot be confirmed. Known Cloud Files tags are regular entries.
pub fn reparse_point_is_link(attributes: u32, tag: u32) -> bool {
    if attributes & FILE_ATTRIBUTE_REPARSE_POINT == 0 {
        return false;
    }
    !is_cloud_files_tag(tag)
}

/// Whether a known Cloud Files entry with these attributes may call its provider on content access.
pub fn cloud_attributes_may_recall(attributes: u32) -> bool {
    attributes & FILE_ATTRIBUTE_REMOTE_MASK != 0
}

/// How a cache path may be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheFileKind {
    Missing,
    Local,
    CloudRemote,
    Protected,
}

/// Test-only synthetic reparse metadata. Rules are registered process-wide keyed by their exact paths so
/// the runtime downloader's worker threads observe the same synthetic tag the test placed on its cache path.
#[derive(Debug, Clone, Copy)]
pub enum SyntheticReparse {
    /// Classify the path as a reparse point carrying this tag.
    Tag(u32),
    /// Classify the path as a reparse point carrying this tag and these file attributes.
    TagWithAttributes { tag: u32, attributes: u32 },
    /// Classify the path as a reparse point whose tag could not be read.
    Unreadable,
}

fn synthetic_kind(s: SyntheticReparse) -> CacheFileKind {
    match s {
        SyntheticReparse::Tag(tag) => {
            if is_cloud_files_tag(tag) {
                CacheFileKind::Local
            } else {
                CacheFileKind::Protected
            }
        }
        SyntheticReparse::TagWithAttributes { tag, attributes } => {
            if !is_cloud_files_tag(tag) || reparse_point_is_link(attributes, tag) {
                CacheFileKind::Protected
            } else if cloud_attributes_may_recall(attributes) {
                CacheFileKind::CloudRemote
            } else {
                CacheFileKind::Local
            }
        }
        SyntheticReparse::Unreadable => CacheFileKind::Protected,
    }
}

/// Test hooks used by the unit/integration tests of this workspace. A normal build has no rules, no
/// pause hooks and zero content-read counters, so every fast path costs only one atomic load.
pub mod test_hooks {
    use super::*;

    type Rule = Arc<dyn Fn(&Path) -> Option<SyntheticReparse> + Send + Sync>;
    struct RuleEntry {
        id: u64,
        rule: Rule,
    }

    static NEXT_RULE: AtomicU64 = AtomicU64::new(0);
    static RULE_COUNT: AtomicUsize = AtomicUsize::new(0);
    static RULES: OnceLock<Mutex<Vec<RuleEntry>>> = OnceLock::new();

    struct PopRule(u64);
    impl Drop for PopRule {
        fn drop(&mut self) {
            if let Some(rules) = RULES.get() {
                let mut rules = rules.lock().unwrap_or_else(|p| p.into_inner());
                rules.retain(|r| r.id != self.0);
                RULE_COUNT.fetch_sub(1, Ordering::AcqRel);
            }
        }
    }

    /// Runs `f` with a process-wide synthetic classification rule while `f` runs. The rule only matches the
    /// paths its closure accepts (tests use unique temporary paths), and is removed on drop or panic.
    pub fn with_rule<R>(
        rule: impl Fn(&Path) -> Option<SyntheticReparse> + Send + Sync + 'static,
        f: impl FnOnce() -> R,
    ) -> R {
        let id = NEXT_RULE.fetch_add(1, Ordering::Relaxed);
        RULES
            .get_or_init(|| Mutex::new(Vec::new()))
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(RuleEntry { id, rule: Arc::new(rule) });
        RULE_COUNT.fetch_add(1, Ordering::AcqRel);
        let _pop = PopRule(id);
        f()
    }

    pub fn lookup(path: &Path) -> Option<SyntheticReparse> {
        if RULE_COUNT.load(Ordering::Acquire) == 0 {
            return None;
        }
        let snapshot: Vec<Rule> = RULES
            .get()?
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .rev()
            .map(|r| r.rule.clone())
            .collect();
        snapshot.iter().find_map(|rule| rule(path))
    }

    static READS: OnceLock<Mutex<HashMap<PathBuf, usize>>> = OnceLock::new();

    pub(crate) fn note_content_read(path: &Path) {
        let mut reads = READS.get_or_init(|| Mutex::new(HashMap::new())).lock().unwrap_or_else(|p| p.into_inner());
        *reads.entry(path.to_path_buf()).or_insert(0) += 1;
    }

    /// How many times this process opened/read content bytes of `path` through the cache guard.
    pub fn content_reads(path: &Path) -> usize {
        READS
            .get()
            .and_then(|r| r.lock().unwrap_or_else(|p| p.into_inner()).get(path).copied())
            .unwrap_or(0)
    }

    pub fn reset_content_reads(path: &Path) {
        if let Some(reads) = READS.get() {
            reads.lock().unwrap_or_else(|p| p.into_inner()).remove(path);
        }
    }

    type PauseHook = Arc<dyn Fn() + Send + Sync>;
    type PauseSlot = OnceLock<Mutex<Vec<(PathBuf, PauseHook)>>>;
    static PAUSE_BEFORE_PUBLISH: PauseSlot = OnceLock::new();
    static PAUSE_BEFORE_PARK: PauseSlot = OnceLock::new();
    static PAUSE_BEFORE_COMMIT: PauseSlot = OnceLock::new();
    static PAUSE_AFTER_COMMIT: PauseSlot = OnceLock::new();

    fn install(slot: &PauseSlot, path: &Path, hook: impl Fn() + Send + Sync + 'static) {
        slot.get_or_init(|| Mutex::new(Vec::new()))
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push((path.to_path_buf(), Arc::new(hook)));
    }

    fn run(slot: &PauseSlot, path: &Path) {
        let Some(slot) = slot.get() else { return };
        let hook = {
            let mut guard = slot.lock().unwrap_or_else(|p| p.into_inner());
            guard
                .iter()
                .rposition(|(paused, _)| paused == path)
                .map(|index| guard.remove(index).1)
        };
        if let Some(hook) = hook {
            hook();
        }
    }

    /// Runs `hook` in the next asset publication of `path`, before the destination is inspected.
    pub fn pause_before_publish(path: &Path, hook: impl Fn() + Send + Sync + 'static) {
        install(&PAUSE_BEFORE_PUBLISH, path, hook);
    }

    /// Runs `hook` in the next asset publication of `path`, after the existing corrupt entry was verified
    /// and before it is moved aside.
    pub fn pause_before_park(path: &Path, hook: impl Fn() + Send + Sync + 'static) {
        install(&PAUSE_BEFORE_PARK, path, hook);
    }

    /// Runs `hook` in the next asset publication of `path`, after every check (and parking) and right before
    /// the atomic no-replace commit of the downloaded partial file.
    pub fn pause_before_commit(path: &Path, hook: impl Fn() + Send + Sync + 'static) {
        install(&PAUSE_BEFORE_COMMIT, path, hook);
    }

    /// Runs `hook` in the next asset publication of `path`, after the downloaded partial file was committed
    /// to the destination and before the publication finishes its cleanup.
    pub fn pause_after_commit(path: &Path, hook: impl Fn() + Send + Sync + 'static) {
        install(&PAUSE_AFTER_COMMIT, path, hook);
    }

    pub(crate) fn run_pause_before_publish(path: &Path) {
        run(&PAUSE_BEFORE_PUBLISH, path);
    }

    pub(crate) fn run_pause_before_park(path: &Path) {
        run(&PAUSE_BEFORE_PARK, path);
    }

    pub(crate) fn run_pause_before_commit(path: &Path) {
        run(&PAUSE_BEFORE_COMMIT, path);
    }

    pub(crate) fn run_pause_after_commit(path: &Path) {
        run(&PAUSE_AFTER_COMMIT, path);
    }

    #[cfg(target_os = "linux")]
    struct RenameFaultEntry {
        id: u64,
        root: PathBuf,
        fail_rename_noreplace: bool,
        fail_hard_link: bool,
    }

    #[cfg(target_os = "linux")]
    static NEXT_RENAME_FAULT: AtomicU64 = AtomicU64::new(0);
    #[cfg(target_os = "linux")]
    static RENAME_FAULT_COUNT: AtomicUsize = AtomicUsize::new(0);
    #[cfg(target_os = "linux")]
    static RENAME_FAULTS: OnceLock<Mutex<Vec<RenameFaultEntry>>> = OnceLock::new();

    #[cfg(target_os = "linux")]
    struct PopRenameFault(u64);
    #[cfg(target_os = "linux")]
    impl Drop for PopRenameFault {
        fn drop(&mut self) {
            if let Some(faults) = RENAME_FAULTS.get() {
                let mut faults = faults.lock().unwrap_or_else(|p| p.into_inner());
                faults.retain(|f| f.id != self.0);
                RENAME_FAULT_COUNT.fetch_sub(1, Ordering::AcqRel);
            }
        }
    }

    /// Deterministic Linux fault injection for the atomic no-replace rename and/or the hard-link fallback.
    /// Only paths under `root` are affected, so parallel tests stay isolated and the filesystem is untouched.
    #[cfg(target_os = "linux")]
    pub fn with_rename_faults<R>(
        root: &Path,
        fail_rename_noreplace: bool,
        fail_hard_link: bool,
        f: impl FnOnce() -> R,
    ) -> R {
        let id = NEXT_RENAME_FAULT.fetch_add(1, Ordering::Relaxed);
        RENAME_FAULTS
            .get_or_init(|| Mutex::new(Vec::new()))
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(RenameFaultEntry { id, root: root.to_path_buf(), fail_rename_noreplace, fail_hard_link });
        RENAME_FAULT_COUNT.fetch_add(1, Ordering::AcqRel);
        let _pop = PopRenameFault(id);
        f()
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn rename_faults(from: &Path, to: &Path) -> (bool, bool) {
        if RENAME_FAULT_COUNT.load(Ordering::Acquire) == 0 {
            return (false, false);
        }
        let Some(faults) = RENAME_FAULTS.get() else { return (false, false) };
        let faults = faults.lock().unwrap_or_else(|p| p.into_inner());
        let mut result = (false, false);
        for entry in faults.iter().rev() {
            if from.starts_with(&entry.root) || to.starts_with(&entry.root) {
                result.0 |= entry.fail_rename_noreplace;
                result.1 |= entry.fail_hard_link;
            }
        }
        result
    }

    /// Whether this filesystem supports Linux `renameat2(RENAME_NOREPLACE)`; used by tests to skip the atomic
    /// path on filesystems (for example WSL's drvfs) that reject the flag and exercise the hard-link fallback.
    #[cfg(target_os = "linux")]
    pub fn rename_noreplace_supported(dir: &Path) -> bool {
        static NEXT_PROBE: AtomicU64 = AtomicU64::new(0);
        let n = NEXT_PROBE.fetch_add(1, Ordering::Relaxed);
        let src = dir.join(format!(".plinth-rename-probe-src-{}-{n}", std::process::id()));
        let dst = dir.join(format!(".plinth-rename-probe-dst-{}-{n}", std::process::id()));
        if std::fs::write(&src, b"probe").is_err() {
            return false;
        }
        let supported = super::linux_rename_noreplace_raw(&src, &dst).is_ok();
        let _ = std::fs::remove_file(&src);
        let _ = std::fs::remove_file(&dst);
        supported
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct CacheEntry {
    pub kind: CacheFileKind,
    pub identity: Option<FileIdentity>,
    pub len: u64,
    pub modified: Option<SystemTime>,
}

impl CacheEntry {
    fn missing() -> CacheEntry {
        CacheEntry { kind: CacheFileKind::Missing, identity: None, len: 0, modified: None }
    }

    fn protected() -> CacheEntry {
        CacheEntry { kind: CacheFileKind::Protected, identity: None, len: 0, modified: None }
    }
}

#[cfg(windows)]
fn file_attribute_tag(file: &File) -> Option<(u32, u32)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::Storage::FileSystem::{
        FileAttributeTagInfo, GetFileInformationByHandleEx, FILE_ATTRIBUTE_TAG_INFO,
    };
    let mut info: FILE_ATTRIBUTE_TAG_INFO = unsafe { std::mem::zeroed() };
    // SAFETY: `file` owns a live handle for the call, and `info` is a valid out parameter of the requested size.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle() as HANDLE,
            FileAttributeTagInfo,
            &mut info as *mut FILE_ATTRIBUTE_TAG_INFO as *mut core::ffi::c_void,
            std::mem::size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
        )
    };
    (ok != 0).then_some((info.FileAttributes, info.ReparseTag))
}

#[cfg(windows)]
fn open_metadata_handle(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    let mut open = OpenOptions::new();
    open.access_mode(FILE_READ_ATTRIBUTES);
    open.custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL);
    open.open(path)
}

#[cfg(windows)]
fn file_basic_change_time(file: &File) -> Option<i64> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::Storage::FileSystem::{FileBasicInfo, GetFileInformationByHandleEx, FILE_BASIC_INFO};
    let mut info: FILE_BASIC_INFO = unsafe { std::mem::zeroed() };
    // SAFETY: `file` owns the live metadata handle for the call, and `info` is a valid out parameter.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle() as HANDLE,
            FileBasicInfo,
            &mut info as *mut FILE_BASIC_INFO as *mut core::ffi::c_void,
            std::mem::size_of::<FILE_BASIC_INFO>() as u32,
        )
    };
    (ok != 0).then_some(info.ChangeTime)
}

/// Shared Windows inspector. `read_change_time` is false for the existing classification path so its behavior and
/// handle usage stay identical; the narrow snapshot reads ChangeTime on the same already-open handle.
#[cfg(windows)]
fn inspect_windows_real(path: &Path, read_change_time: bool) -> (CacheEntry, Option<i64>) {
    let file = match open_metadata_handle(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return (CacheEntry::missing(), None),
        Err(_) => return (CacheEntry::protected(), None),
    };
    let meta = match file.metadata() {
        Ok(meta) => meta,
        Err(_) => return (CacheEntry::protected(), None),
    };
    if meta.file_type().is_symlink() {
        return (CacheEntry::protected(), None);
    }
    let Some((attributes, tag)) = file_attribute_tag(&file) else {
        return (CacheEntry::protected(), None);
    };
    let kind = if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        if !is_cloud_files_tag(tag) || reparse_point_is_link(attributes, tag) {
            CacheFileKind::Protected
        } else if cloud_attributes_may_recall(attributes) {
            CacheFileKind::CloudRemote
        } else {
            CacheFileKind::Local
        }
    } else if meta.is_file() {
        CacheFileKind::Local
    } else {
        CacheFileKind::Protected
    };
    let kind = if matches!(kind, CacheFileKind::Protected) || meta.is_file() { kind } else { CacheFileKind::Protected };
    let change_time = if read_change_time { file_basic_change_time(&file) } else { None };
    (CacheEntry { kind, identity: file_identity(&file), len: meta.len(), modified: meta.modified().ok() }, change_time)
}

#[cfg(windows)]
fn inspect_real(path: &Path) -> CacheEntry {
    inspect_windows_real(path, false).0
}

/// A metadata-only snapshot from one attributes-only, no-recall Windows handle. `change_time` is
/// `FILE_BASIC_INFO.ChangeTime` in Win32 ticks; only equality should be used for cache-key purposes. Classification,
/// reparse policy, handle sharing and no-recall behavior are reused unchanged; no content is opened and the path is
/// not reopened.
#[cfg(windows)]
#[derive(Debug, Clone, Copy)]
pub struct MetadataSnapshot {
    pub kind: CacheFileKind,
    pub identity: Option<FileIdentity>,
    pub change_time: Option<i64>,
    pub len: u64,
    pub modified: Option<SystemTime>,
}

/// Narrow runtime metadata snapshot for a future Windows manifest-less cache-key decision. It does not change
/// `cache_file_kind`/`inspect_real` classification, and no production caller is wired to it.
#[cfg(windows)]
pub fn metadata_snapshot(path: &Path) -> MetadataSnapshot {
    let (entry, change_time) = inspect_windows_real(path, true);
    MetadataSnapshot { kind: entry.kind, identity: entry.identity, change_time, len: entry.len, modified: entry.modified }
}

#[cfg(not(windows))]
fn inspect_real(path: &Path) -> CacheEntry {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return CacheEntry::missing(),
        Err(_) => return CacheEntry::protected(),
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return CacheEntry::protected();
    }
    let file = match OpenOptions::new().read(true).open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return CacheEntry::missing(),
        Err(_) => return CacheEntry::protected(),
    };
    let fmeta = match file.metadata() {
        Ok(meta) => meta,
        Err(_) => return CacheEntry::protected(),
    };
    if !fmeta.is_file() {
        return CacheEntry::protected();
    }
    let identity = file_identity(&file);
    #[cfg(unix)]
    {
        let meta_identity = crate::filelock::metadata_identity(&meta);
        if identity.is_none() || identity != meta_identity {
            return CacheEntry::protected();
        }
    }
    CacheEntry { kind: CacheFileKind::Local, identity, len: fmeta.len(), modified: fmeta.modified().ok() }
}

fn inspect_cache_entry_inner(path: &Path, alias: Option<&Path>) -> CacheEntry {
    let synthetic = test_hooks::lookup(path).or_else(|| alias.and_then(test_hooks::lookup));
    let base = inspect_real(path);
    match synthetic {
        Some(rule) => CacheEntry { kind: synthetic_kind(rule), ..base },
        None => base,
    }
}

/// Classifies a cache path using metadata only, without following links or recalling Cloud Files content.
pub fn cache_file_kind(path: &Path) -> CacheFileKind {
    inspect_cache_entry_inner(path, None).kind
}

fn open_content_handle(path: &Path, allow_recall: bool) -> io::Result<File> {
    let mut open = OpenOptions::new();
    open.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let mut flags = FILE_FLAG_OPEN_REPARSE_POINT;
        if !allow_recall {
            flags |= FILE_FLAG_OPEN_NO_RECALL;
        }
        open.custom_flags(flags);
    }
    open.open(path)
}

fn handle_is_safe_content(file: &File, meta: &std::fs::Metadata, allow_cloud: bool) -> bool {
    if meta.file_type().is_symlink() || !meta.is_file() {
        return false;
    }
    #[cfg(windows)]
    {
        let Some((attributes, tag)) = file_attribute_tag(file) else {
            return false;
        };
        if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            if !is_cloud_files_tag(tag) || reparse_point_is_link(attributes, tag) {
                return false;
            }
            if cloud_attributes_may_recall(attributes) && !allow_cloud {
                return false;
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = allow_cloud;
    }
    true
}

/// Opens a cache file for content verification only when it is classified `Local` before and after
/// opening, using a no-recall handle on Windows. A placeholder that became remote fails closed without
/// a provider callback.
pub fn open_local_cache_content(path: &Path) -> Option<File> {
    let first = inspect_cache_entry_inner(path, None);
    if first.kind != CacheFileKind::Local {
        return None;
    }
    let file = open_content_handle(path, false).ok()?;
    let meta = file.metadata().ok()?;
    if !handle_is_safe_content(&file, &meta, false) {
        return None;
    }
    if first.identity.is_some() && file_identity(&file) != first.identity {
        return None;
    }
    let after = inspect_cache_entry_inner(path, None);
    if after.kind != CacheFileKind::Local || after.identity != first.identity {
        return None;
    }
    Some(file)
}

fn open_verified_cache_content(path: &Path, first: CacheEntry) -> Option<File> {
    let allow_cloud = first.kind == CacheFileKind::CloudRemote;
    let file = open_content_handle(path, allow_cloud).ok()?;
    let meta = file.metadata().ok()?;
    if !handle_is_safe_content(&file, &meta, allow_cloud) {
        return None;
    }
    if first.identity.is_some() && file_identity(&file) != first.identity {
        return None;
    }
    let after = inspect_cache_entry_inner(path, None);
    match after.kind {
        CacheFileKind::Protected | CacheFileKind::Missing => return None,
        CacheFileKind::Local => {}
        CacheFileKind::CloudRemote if allow_cloud => {}
        CacheFileKind::CloudRemote => return None,
    }
    if after.identity != first.identity {
        return None;
    }
    Some(file)
}

fn hash_file(path: &Path, file: &mut File) -> io::Result<(String, u64)> {
    test_hooks::note_content_read(path);
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    let mut total = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
    Ok((hex::encode(hasher.finalize()), total))
}

pub(crate) enum AssetDedup {
    Verified { size: u64 },
    NotVerified { replaceable: Option<CacheEntry> },
}

fn protected_cache_error(path: &Path) -> Error {
    Error::Unsupported(format!(
        "The cached archive {} is a link or an unconfirmed filesystem entry; Plinth left it in place and did not download over or remove it.",
        path.display()
    ))
}

fn changed_cache_error(path: &Path) -> Error {
    Error::Unsupported(format!(
        "The cached archive {} appeared or changed while the download was running; Plinth left it in place and did not overwrite or remove it.",
        path.display()
    ))
}

fn same_identity_length_time(a: &CacheEntry, b: &CacheEntry) -> bool {
    a.identity.is_some()
        && a.identity == b.identity
        && a.len == b.len
        && a.modified == b.modified
}

fn same_entry(a: CacheEntry, b: CacheEntry) -> bool {
    a.kind == b.kind && same_identity_length_time(&a, &b)
}

/// During content verification a `CloudRemote` entry may hydrate into the same file now classified `Local`.
/// That residency transition is the only kind change accepted, and only when identity, length and mtime match.
fn same_verified_entry(a: CacheEntry, b: CacheEntry) -> bool {
    if a.kind == CacheFileKind::CloudRemote && b.kind == CacheFileKind::Local {
        return same_identity_length_time(&a, &b);
    }
    same_entry(a, b)
}

/// Verifies an existing asset cache entry before a download starts. A `Local` entry is opened/hashed only
/// through a no-recall handle; a `CloudRemote` entry is verified only because the engine has already passed
/// its full budget/space gate (and the caller explicitly allows the verification read). `Protected` entries
/// are refused without any content read. The returned snapshot records what may later be replaced if it is
/// still the exact same file at publication time.
pub(crate) fn check_asset_cache(dest: &Path, expected_sha: &str, expected_size: u64) -> Result<AssetDedup> {
    let first = inspect_cache_entry_inner(dest, None);
    match first.kind {
        CacheFileKind::Missing => Ok(AssetDedup::NotVerified { replaceable: None }),
        CacheFileKind::Protected => Err(protected_cache_error(dest)),
        CacheFileKind::Local | CacheFileKind::CloudRemote => {
            if first.identity.is_none() {
                return Err(protected_cache_error(dest));
            }
            if first.len != expected_size {
                return Ok(AssetDedup::NotVerified { replaceable: Some(first) });
            }
            let Some(mut file) = open_verified_cache_content(dest, first) else {
                return Err(Error::Unsupported(format!(
                    "The cached archive {} could not be opened safely for verification; Plinth left it in place and did not download over it.",
                    dest.display()
                )));
            };
            let (sha, len) = hash_file(dest, &mut file).map_err(|source| Error::Io { path: dest.to_path_buf(), source })?;
            drop(file);
            let after = inspect_cache_entry_inner(dest, None);
            if after.kind == CacheFileKind::Protected {
                return Err(protected_cache_error(dest));
            }
            if !same_verified_entry(first, after) {
                return Err(Error::Unsupported(format!(
                    "The cached archive {} changed while Plinth was verifying it; Plinth left it in place and did not download over it.",
                    dest.display()
                )));
            }
            if len == expected_size && sha.eq_ignore_ascii_case(expected_sha) {
                Ok(AssetDedup::Verified { size: len })
            } else {
                // Snapshot what verification actually observed (including a hydrated `Local` entry) so a later
                // replacement only proceeds for that same file, not for a different entry at the same path.
                Ok(AssetDedup::NotVerified { replaceable: Some(after) })
            }
        }
    }
}

enum MoveFailure {
    Cancelled,
    Io(io::Error),
}

fn is_in_use(e: &io::Error) -> bool {
    cfg!(windows) && matches!(e.raw_os_error(), Some(5) | Some(32) | Some(33))
}

fn wait_or_cancel(cancelled: &dyn Fn() -> bool) {
    let mut left = PAUSE;
    while !left.is_zero() {
        if cancelled() {
            return;
        }
        let step = left.min(Duration::from_millis(10));
        std::thread::sleep(step);
        left = left.saturating_sub(step);
    }
}

fn rename_no_replace_when(from: &Path, to: &Path, cancelled: &dyn Fn() -> bool) -> std::result::Result<(), MoveFailure> {
    let started = Instant::now();
    loop {
        if cancelled() {
            return Err(MoveFailure::Cancelled);
        }
        match rename_no_replace_once(from, to) {
            Ok(()) => return Ok(()),
            Err(e) => {
                if cancelled() {
                    return Err(MoveFailure::Cancelled);
                }
                if !is_in_use(&e) {
                    return Err(MoveFailure::Io(e));
                }
                if started.elapsed() >= SETTLE {
                    return Err(MoveFailure::Io(io::Error::new(
                        e.kind(),
                        format!("{e}. Another program still has it open; try again in a moment"),
                    )));
                }
                wait_or_cancel(cancelled);
            }
        }
    }
}

#[cfg(windows)]
fn wide_extended_path(path: &Path) -> io::Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    let absolute = std::path::absolute(path)?;
    let mut wide: Vec<u16> = absolute.as_os_str().encode_wide().collect();
    let slash = '\\' as u16;
    let forward = '/' as u16;
    for unit in &mut wide {
        if *unit == forward {
            *unit = slash;
        }
    }
    let question = '?' as u16;
    let dot = '.' as u16;
    let mut out = Vec::with_capacity(wide.len() + 8);
    if wide.starts_with(&[slash, slash, question, slash]) || wide.starts_with(&[slash, slash, dot, slash]) {
        out.extend_from_slice(&wide);
    } else if wide.starts_with(&[slash, slash]) {
        out.extend_from_slice(&[slash, slash, question, slash]);
        out.extend_from_slice(&['U' as u16, 'N' as u16, 'C' as u16, slash]);
        out.extend_from_slice(&wide[2..]);
    } else {
        out.extend_from_slice(&[slash, slash, question, slash]);
        out.extend_from_slice(&wide);
    }
    out.push(0);
    Ok(out)
}

#[cfg(windows)]
fn rename_no_replace_once(from: &Path, to: &Path) -> io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
    let from = wide_extended_path(from)?;
    let to = wide_extended_path(to)?;
    // SAFETY: both paths are NUL-terminated wide strings that outlive the call; flags 0 is an atomic move
    // without replacing or deleting an existing target.
    let moved = unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) };
    if moved != 0 {
        return Ok(());
    }
    Err(io::Error::last_os_error())
}

#[cfg(target_os = "linux")]
fn linux_rename_noreplace_raw(from: &Path, to: &Path) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::raw::{c_char, c_int, c_uint};
    use std::os::unix::ffi::OsStrExt;
    extern "C" {
        fn renameat2(
            olddirfd: c_int,
            oldpath: *const c_char,
            newdirfd: c_int,
            newpath: *const c_char,
            flags: c_uint,
        ) -> c_int;
    }
    const AT_FDCWD: c_int = -100;
    const RENAME_NOREPLACE: c_uint = 1;
    let from = CString::new(from.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains an interior NUL byte"))?;
    let to = CString::new(to.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains an interior NUL byte"))?;
    // SAFETY: both CStrings are NUL-terminated and live for the call; AT_FDCWD ignores the directory descriptors.
    let rc = unsafe { renameat2(AT_FDCWD, from.as_ptr(), AT_FDCWD, to.as_ptr(), RENAME_NOREPLACE) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(target_os = "linux")]
fn linux_rename_noreplace_unsupported(error: &io::Error) -> bool {
    // EINVAL: this filesystem (e.g. WSL drvfs) rejects RENAME_NOREPLACE; ENOSYS: no renameat2 at all;
    // EOPNOTSUPP/ENOTSUP: filesystem refuses the flag; EXDEV: overlay-style filesystem cannot honor it.
    matches!(error.raw_os_error(), Some(18) | Some(22) | Some(38) | Some(95))
}

#[cfg(target_os = "linux")]
fn linux_rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    if test_hooks::rename_faults(from, to).0 {
        return Err(io::Error::from_raw_os_error(38));
    }
    linux_rename_noreplace_raw(from, to)
}

#[cfg(not(windows))]
fn hard_link_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    if test_hooks::rename_faults(from, to).1 {
        return Err(io::Error::from_raw_os_error(95));
    }
    // Hard-linking is the atomic no-replace compatible path for filesystems that support it: it fails if `to` exists.
    std::fs::hard_link(from, to)?;
    if let Err(e) = std::fs::remove_file(from) {
        // Leave both names untouched; `to` holds the verified bytes and `from` can be inspected/cleaned safely.
        return Err(e);
    }
    Ok(())
}

#[cfg(not(windows))]
fn rename_no_replace_once(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    match linux_rename_noreplace(from, to) {
        Ok(()) => return Ok(()),
        Err(e) if linux_rename_noreplace_unsupported(&e) => {}
        Err(e) => return Err(e),
    }
    hard_link_no_replace(from, to)
}

fn unoccupied_backup(dest: &Path) -> Result<PathBuf> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let parent = dest
        .parent()
        .ok_or_else(|| Error::Unsupported(format!("cannot choose a recovery name for {}", dest.display())))?;
    let name = dest
        .file_name()
        .ok_or_else(|| Error::Unsupported(format!("cannot choose a recovery name for {}", dest.display())))?;
    loop {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let mut hidden = OsString::from(".");
        hidden.push(name);
        hidden.push(format!(".replaced-{}-{n}", std::process::id()));
        let candidate = parent.join(hidden);
        match std::fs::symlink_metadata(&candidate) {
            Ok(_) => continue,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(candidate),
            Err(source) => return Err(Error::Io { path: candidate, source }),
        }
    }
}

struct Parked {
    path: PathBuf,
    entry: CacheEntry,
}

fn restore_parked_or(dest: &Path, parked: &Path, error: Error) -> Error {
    match rename_no_replace_when(parked, dest, &|| false) {
        Ok(()) => error,
        Err(MoveFailure::Io(e)) => Error::Unsupported(format!(
            "{error}; the previous cached archive for {} is kept at {} for recovery ({e})",
            dest.display(),
            parked.display()
        )),
        Err(MoveFailure::Cancelled) => unreachable!("the restore move never cancels"),
    }
}

#[cfg(windows)]
fn remove_verified_handle(path: &Path, expected: FileIdentity) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::Storage::FileSystem::{
        FileDispositionInfo, SetFileInformationByHandle, DELETE, FILE_DISPOSITION_INFO, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_FLAG_OPEN_NO_RECALL, FILE_READ_ATTRIBUTES,
    };
    let mut open = OpenOptions::new();
    open.access_mode(DELETE | FILE_READ_ATTRIBUTES);
    open.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL);
    let Ok(file) = open.open(path) else { return false };
    let Ok(meta) = file.metadata() else { return false };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return false;
    }
    if file_identity(&file) != Some(expected) {
        return false;
    }
    let Some((attributes, tag)) = file_attribute_tag(&file) else { return false };
    if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 && (!is_cloud_files_tag(tag) || reparse_point_is_link(attributes, tag)) {
        return false;
    }
    let mut disposition = FILE_DISPOSITION_INFO { DeleteFile: 1 };
    // SAFETY: `file` is a live handle, and `disposition` is a valid `FILE_DISPOSITION_INFO` for the call.
    let ok = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle() as HANDLE,
            FileDispositionInfo,
            &mut disposition as *mut FILE_DISPOSITION_INFO as *mut core::ffi::c_void,
            std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    };
    drop(file);
    ok != 0
}

fn remove_verified_parked(parked: &Parked) {
    let now = inspect_cache_entry_inner(&parked.path, None);
    if now.kind == CacheFileKind::Protected
        || now.identity.is_none()
        || now.identity != parked.entry.identity
        || now.len != parked.entry.len
    {
        return;
    }
    #[cfg(windows)]
    {
        if let Some(identity) = parked.entry.identity {
            let _ = remove_verified_handle(&parked.path, identity);
        }
    }
    #[cfg(not(windows))]
    {
        let _ = std::fs::remove_file(&parked.path);
    }
}

fn is_already_exists(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::AlreadyExists || e.raw_os_error() == Some(183)
}

/// Publishes the verified partial file to `dest` with an atomic no-replace move. If an existing corrupt cache
/// entry was recorded before the download, it is parked under a hidden sibling only when its captured identity
/// still matches, and restored if the new file cannot be committed. A link, unknown tag, unreadable entry,
/// newly appeared plain file or concurrent replacement is left untouched and reported as a safe failure.
pub(crate) fn publish_asset(
    part: &Path,
    state_path: &Path,
    dest: &Path,
    replaceable: Option<CacheEntry>,
    cancelled: &dyn Fn() -> bool,
) -> Result<()> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|source| Error::Io { path: parent.to_path_buf(), source })?;
    }
    if cancelled() {
        return Err(Error::Cancelled);
    }
    test_hooks::run_pause_before_publish(dest);
    if cancelled() {
        return Err(Error::Cancelled);
    }
    let current = inspect_cache_entry_inner(dest, None);
    let mut parked: Option<Parked> = None;
    match current.kind {
        CacheFileKind::Protected => return Err(protected_cache_error(dest)),
        CacheFileKind::Missing => {}
        CacheFileKind::Local | CacheFileKind::CloudRemote => {
            let Some(expected) = replaceable else { return Err(changed_cache_error(dest)) };
            if !same_entry(expected, current) {
                return Err(changed_cache_error(dest));
            }
            test_hooks::run_pause_before_park(dest);
            if cancelled() {
                return Err(Error::Cancelled);
            }
            let recheck = inspect_cache_entry_inner(dest, None);
            if recheck.kind == CacheFileKind::Protected {
                return Err(protected_cache_error(dest));
            }
            if !same_entry(expected, recheck) {
                return Err(changed_cache_error(dest));
            }
            let backup = unoccupied_backup(dest)?;
            match rename_no_replace_when(dest, &backup, cancelled) {
                Ok(()) => {}
                Err(MoveFailure::Cancelled) => return Err(Error::Cancelled),
                Err(MoveFailure::Io(e)) => {
                    return Err(Error::Unsupported(format!(
                        "The cached archive {} could not be moved aside safely ({e}); Plinth left it in place and did not overwrite or remove it.",
                        dest.display()
                    )))
                }
            }
            let after = inspect_cache_entry_inner(&backup, Some(dest));
            if !same_entry(expected, after) {
                let err = Error::Unsupported(format!(
                    "The cached archive {} changed while Plinth was moving it aside; it was put back in place and nothing was overwritten.",
                    dest.display()
                ));
                return Err(restore_parked_or(dest, &backup, err));
            }
            if cancelled() {
                return Err(restore_parked_or(dest, &backup, Error::Cancelled));
            }
            parked = Some(Parked { path: backup, entry: expected });
        }
    }
    test_hooks::run_pause_before_commit(dest);
    if cancelled() {
        if let Some(p) = parked {
            return Err(restore_parked_or(dest, &p.path, Error::Cancelled));
        }
        return Err(Error::Cancelled);
    }
    match rename_no_replace_when(part, dest, cancelled) {
        Ok(()) => {
            test_hooks::run_pause_after_commit(dest);
            let _ = std::fs::remove_file(state_path);
            if let Some(p) = &parked {
                remove_verified_parked(p);
            }
            Ok(())
        }
        Err(MoveFailure::Cancelled) => {
            if let Some(p) = parked {
                Err(restore_parked_or(dest, &p.path, Error::Cancelled))
            } else {
                Err(Error::Cancelled)
            }
        }
        Err(MoveFailure::Io(e)) => {
            let err = if is_already_exists(&e) {
                Error::Unsupported(format!(
                    "The cached archive {} appeared while the download was being committed; Plinth left it in place and did not overwrite or remove it.",
                    dest.display()
                ))
            } else {
                Error::Unsupported(format!(
                    "Could not publish the downloaded archive at {}: {e}; Plinth left any existing item in place.",
                    dest.display()
                ))
            };
            if let Some(p) = parked {
                Err(restore_parked_or(dest, &p.path, err))
            } else {
                Err(err)
            }
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn linux_rename_prefers_atomic_noreplace_and_keeps_hard_link_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("part-atomic");
        let dst = dir.path().join("dest-atomic");
        std::fs::write(&src, b"new").unwrap();
        if test_hooks::rename_noreplace_supported(dir.path()) {
            let res = test_hooks::with_rename_faults(dir.path(), false, true, || rename_no_replace_once(&src, &dst));
            assert!(res.is_ok(), "atomic rename must publish when hard links are unavailable: {res:?}");
            assert_eq!(std::fs::read(&dst).unwrap(), b"new");
            assert!(!src.exists());
        }

        let src2 = dir.path().join("part-fallback");
        let dst2 = dir.path().join("dest-fallback");
        std::fs::write(&src2, b"fallback").unwrap();
        let res2 = test_hooks::with_rename_faults(dir.path(), true, false, || rename_no_replace_once(&src2, &dst2));
        assert!(res2.is_ok(), "the hard-link fallback must still work: {res2:?}");
        assert_eq!(std::fs::read(&dst2).unwrap(), b"fallback");
        assert!(!src2.exists());

        let src3 = dir.path().join("part-kept");
        let dst3 = dir.path().join("dest-kept");
        std::fs::write(&src3, b"new").unwrap();
        std::fs::write(&dst3, b"keep").unwrap();
        let err = rename_no_replace_once(&src3, &dst3).unwrap_err();
        assert!(is_already_exists(&err), "an existing target must fail as already exists: {err:?}");
        assert_eq!(std::fs::read(&dst3).unwrap(), b"keep");
        assert_eq!(std::fs::read(&src3).unwrap(), b"new");
    }

    #[test]
    fn linux_rename_fails_safely_when_both_primitives_are_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("part");
        let dst = dir.path().join("dest-free");
        std::fs::write(&src, b"new").unwrap();
        let err = test_hooks::with_rename_faults(dir.path(), true, true, || rename_no_replace_once(&src, &dst)).unwrap_err();
        assert!(err.raw_os_error().is_some(), "the real primitive error is kept: {err:?}");
        assert!(!dst.exists(), "a failed commit must not expose a partial or half file");
        assert_eq!(std::fs::read(&src).unwrap(), b"new", "the source stays recoverable");

        let dst2 = dir.path().join("dest-existing");
        std::fs::write(&dst2, b"keep").unwrap();
        let err2 = test_hooks::with_rename_faults(dir.path(), true, true, || rename_no_replace_once(&src, &dst2)).unwrap_err();
        assert!(err2.raw_os_error().is_some(), "{err2:?}");
        assert_eq!(std::fs::read(&dst2).unwrap(), b"keep", "an existing target is never overwritten");
        assert_eq!(std::fs::read(&src).unwrap(), b"new");
    }
}

#[cfg(all(test, target_os = "windows"))]
mod windows_tests {
    use super::*;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::Storage::FileSystem::{FileBasicInfo, GetFileInformationByHandleEx, FILE_BASIC_INFO};

    fn write_with_mtime(path: &Path, bytes: &[u8], mtime: SystemTime) {
        let mut file = std::fs::File::create(path).unwrap();
        std::io::Write::write_all(&mut file, bytes).unwrap();
        file.set_modified(mtime).unwrap();
    }

    /// Reads FileBasicInfo.ChangeTime from an already-open metadata handle, through the same existing
    /// attributes-only/no-recall handle used by the cache guard. No second open and no content read.
    fn change_time_from_handle(file: &File) -> Option<i64> {
        let mut info: FILE_BASIC_INFO = unsafe { std::mem::zeroed() };
        let ok = unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle() as HANDLE,
                FileBasicInfo,
                &mut info as *mut FILE_BASIC_INFO as *mut core::ffi::c_void,
                std::mem::size_of::<FILE_BASIC_INFO>() as u32,
            )
        };
        (ok != 0).then_some(info.ChangeTime)
    }

    #[test]
    fn metadata_handle_identity_keeps_unchanged_and_separates_same_length_mtime_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("inert");
        let next = dir.path().join("next");
        let mtime = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        write_with_mtime(&target, b"aaaa", mtime);

        // Keep the old object open across creation and rename of the replacement so Windows cannot
        // recycle its file index for the new file; open through the production metadata-only handle.
        let old_handle = open_metadata_handle(&target).expect("attributes-only metadata handle for old file");
        let old_identity = file_identity(&old_handle).expect("file identity from old metadata handle");
        let first = inspect_cache_entry_inner(&target, None);
        let again = inspect_cache_entry_inner(&target, None);
        assert_eq!(first.kind, CacheFileKind::Local);
        assert_eq!(first.identity, Some(old_identity));
        assert_eq!(again.identity, first.identity, "an unchanged file keeps the same identity");
        assert_eq!(file_identity(&old_handle).expect("retained old handle identity"), old_identity);
        let old_change = change_time_from_handle(&old_handle);
        assert!(old_change.is_some(), "the same metadata handle must expose ChangeTime");

        let before = std::fs::metadata(&target).unwrap();
        write_with_mtime(&next, b"bbbb", mtime);
        let next_meta = std::fs::metadata(&next).unwrap();
        assert_eq!((next_meta.len(), next_meta.modified().unwrap()), (before.len(), before.modified().unwrap()));
        std::fs::rename(&next, &target).expect("replace target while the old object is retained by its metadata handle");
        let after = std::fs::metadata(&target).unwrap();
        assert_eq!((after.len(), after.modified().unwrap()), (before.len(), before.modified().unwrap()));

        // The old handle still names the retained old object; the replacement at the same path gets
        // a distinct identity even with equal length and restored mtime.
        assert_eq!(file_identity(&old_handle).expect("old handle stays valid"), old_identity);
        let new_handle = open_metadata_handle(&target).expect("attributes-only metadata handle for replacement");
        let new_identity = file_identity(&new_handle).expect("file identity from replacement metadata handle");
        assert_ne!(old_identity, new_identity, "equal-length, same-mtime replacement must have a different identity while the old object is retained");
        let new_entry = inspect_cache_entry_inner(&target, None);
        assert_eq!(new_entry.kind, CacheFileKind::Local);
        assert_eq!(new_entry.identity, Some(new_identity));
        let new_change = change_time_from_handle(&new_handle);
        assert!(new_change.is_some(), "the same replacement metadata handle must expose ChangeTime; its value may share a coarse tick");
        assert!(old_handle.metadata().is_ok(), "the retained old object remains readable through its metadata handle");
    }

    #[test]
    fn metadata_snapshot_reads_identity_and_change_time_and_preserves_classification() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("inert");
        let next = dir.path().join("next");
        let mtime = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        write_with_mtime(&target, b"aaaa", mtime);

        let old_handle = open_metadata_handle(&target).expect("attributes-only metadata handle for old file");
        let old_identity = file_identity(&old_handle).expect("file identity from old metadata handle");
        let before = metadata_snapshot(&target);
        let again = metadata_snapshot(&target);
        let entry = inspect_cache_entry_inner(&target, None);
        assert_eq!(before.kind, CacheFileKind::Local);
        assert_eq!(before.identity, Some(old_identity));
        assert!(before.change_time.is_some(), "metadata snapshot must read ChangeTime from the same handle");
        assert_eq!(again.identity, before.identity, "unchanged file keeps the same snapshot identity");
        assert_eq!(again.change_time, before.change_time, "unchanged file keeps the same ChangeTime");
        assert_eq!((again.len, again.modified), (before.len, before.modified));
        assert_eq!(entry.kind, before.kind);
        assert_eq!(entry.identity, before.identity);
        assert_eq!(entry.len, before.len);
        assert_eq!(entry.modified, before.modified);
        let old_meta = std::fs::metadata(&target).unwrap();
        assert_eq!(before.len, old_meta.len());
        assert_eq!(before.modified.unwrap(), old_meta.modified().unwrap());

        write_with_mtime(&next, b"bbbb", mtime);
        let next_meta = std::fs::metadata(&next).unwrap();
        assert_eq!((next_meta.len(), next_meta.modified().unwrap()), (old_meta.len(), old_meta.modified().unwrap()));
        std::fs::rename(&next, &target).expect("replace target while the old object is retained by its metadata handle");
        let after_meta = std::fs::metadata(&target).unwrap();
        assert_eq!((after_meta.len(), after_meta.modified().unwrap()), (old_meta.len(), old_meta.modified().unwrap()));
        assert_eq!(file_identity(&old_handle).expect("old handle stays valid"), old_identity);
        let after = metadata_snapshot(&target);
        assert_eq!(after.kind, CacheFileKind::Local);
        assert!(after.identity.is_some(), "replacement metadata snapshot must still expose an identity");
        assert_ne!(after.identity, before.identity, "equal-length same-mtime replacement has a different snapshot identity");
        assert!(after.change_time.is_some(), "same handle must expose ChangeTime after replacement; no fixed-tick inequality is assumed");
        assert_eq!((after.len, after.modified), (before.len, before.modified));

        let directory = metadata_snapshot(dir.path());
        assert_eq!(directory.kind, CacheFileKind::Protected, "existing classification for a directory is unchanged");
        let missing = metadata_snapshot(&dir.path().join("missing"));
        assert_eq!(missing.kind, CacheFileKind::Missing);
        assert_eq!(missing.identity, None);
        assert_eq!(missing.change_time, None);
        assert!(old_handle.metadata().is_ok());
    }
}
