//! Shared classification of Windows reparse points for engine/component install paths.
//!
//! `FILE_ATTRIBUTE_REPARSE_POINT` is set for symbolic links and junctions, but also for Cloud Files
//! placeholders (OneDrive and other sync providers), which are ordinary files and folders whose
//! data is held by a provider and which do not redirect path resolution. Treating every reparse
//! point as a link hides Cloud-synced installs from discovery and refuses them as install targets.
//!
//! Only the known non-name-surrogate Cloud Files tags are accepted as non-links. Name-surrogate
//! tags (junctions, symbolic links), unknown tags, and tags that cannot be read stay conservatively
//! treated as links: callers refuse to follow, replace or remove them. A tag never proves ownership;
//! discovery and replacement still require the install record or the exact component receipt.

use std::path::Path;

/// Windows `FILE_ATTRIBUTE_REPARSE_POINT`.
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
/// Cloud Files residency flag used by the remote-placeholder tests.
const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;
/// Windows `FILE_FLAG_OPEN_NO_RECALL`: metadata handles must never trigger a Cloud Files recall.
const FILE_FLAG_OPEN_NO_RECALL: u32 = 0x0010_0000;
/// Windows `FILE_FLAG_OPEN_REPARSE_POINT` and `FILE_FLAG_BACKUP_SEMANTICS`.
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
/// Windows `FILE_READ_ATTRIBUTES`.
const FILE_READ_ATTRIBUTES: u32 = 0x0080;
/// Windows `IO_REPARSE_TAG_NAME_SURROGATE`: bit 29 of a reparse tag, set when the point stands in for
/// another named entity in the namespace (a junction or a symbolic link).
const IO_REPARSE_TAG_NAME_SURROGATE: u32 = 0x2000_0000;
/// Windows `IO_REPARSE_TAG_CLOUD` (`0x9000001A`). `IO_REPARSE_TAG_CLOUD_1`..`_F` share the tag with
/// the provider nibble in bits 12..15.
const IO_REPARSE_TAG_CLOUD: u32 = 0x9000_001A;
const IO_REPARSE_TAG_CLOUD_MASK: u32 = 0xFFFF_0FFF;
/// Windows `IO_REPARSE_TAG_ONEDRIVE` (`0x80000021`).
const IO_REPARSE_TAG_ONEDRIVE: u32 = 0x8000_0021;

/// Whether `tag` is one of the Cloud Files tags this module knows not to redirect a path.
fn is_cloud_files_tag(tag: u32) -> bool {
    tag & IO_REPARSE_TAG_NAME_SURROGATE == 0
        && (tag == IO_REPARSE_TAG_ONEDRIVE || tag & IO_REPARSE_TAG_CLOUD_MASK == IO_REPARSE_TAG_CLOUD)
}

/// Whether an entry with `attributes` and `tag` must be treated as a path link because it redirects
/// path resolution or its kind cannot be confirmed. Known Cloud Files tags are regular entries.
///
/// Kept pure so the tag matrix can be tested with synthetic values without creating a cloud
/// placeholder or touching a real sync folder.
pub(crate) fn reparse_point_is_link(attributes: u32, tag: u32) -> bool {
    if attributes & FILE_ATTRIBUTE_REPARSE_POINT == 0 {
        return false;
    }
    !is_cloud_files_tag(tag)
}

/// How a cached component archive at `path` may be used before the budget and disk prechecks.
/// Shared with the runtime downloader's cache guard so the precheck, reuse and final publication
/// agree on one classification and one synthetic test hook.
pub(crate) use plinth_runtime::cache_guard::CacheFileKind;

/// Classifies a cache path using metadata only, without following links or recalling Cloud Files content.
pub(crate) fn cache_file_kind(path: &Path) -> CacheFileKind {
    plinth_runtime::cache_guard::cache_file_kind(path)
}

/// Opens a cache file for content verification only when it is classified `Local` before and after
/// opening, through the runtime cache guard's no-recall handle and identity checks.
pub(crate) fn open_local_cache_content(path: &Path) -> Option<std::fs::File> {
    let file = plinth_runtime::cache_guard::open_local_cache_content(path)?;
    #[cfg(test)]
    testing::note_content_read();
    Some(file)
}

#[cfg(windows)]
fn file_attribute_tag(file: &std::fs::File) -> Option<(u32, u32)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::Storage::FileSystem::{
        FileAttributeTagInfo, GetFileInformationByHandleEx, FILE_ATTRIBUTE_TAG_INFO,
    };
    let mut info: FILE_ATTRIBUTE_TAG_INFO = unsafe { std::mem::zeroed() };
    // SAFETY: `file` owns a live handle for the call, and `info` is a valid out parameter of the
    // requested `FileAttributeTagInfo` size.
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

/// Opens `path` itself, without following a symbolic link or junction in its last component, and reads
/// its attributes and reparse tag. `None` means the entry could not be opened or the tag could not be
/// read; callers keep the conservative link treatment in that case.
#[cfg(windows)]
fn path_attribute_tag(path: &Path) -> Option<(u32, u32)> {
    use std::os::windows::fs::OpenOptionsExt;
    let mut open = std::fs::OpenOptions::new();
    // Attributes only, and never recall the data of a Cloud Files placeholder just to classify it.
    open.access_mode(FILE_READ_ATTRIBUTES);
    open.custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL);
    let file = open.open(path).ok()?;
    file_attribute_tag(&file)
}

#[cfg(test)]
fn synthetic_is_link(path: &Path) -> Option<bool> {
    testing::lookup(path).map(|kind| match kind {
        testing::SyntheticReparse::Tag(tag) => reparse_point_is_link(FILE_ATTRIBUTE_REPARSE_POINT, tag),
        testing::SyntheticReparse::TagWithAttributes { tag, attributes } => reparse_point_is_link(attributes, tag),
        testing::SyntheticReparse::Unreadable => true,
    })
}

/// Whether the entry at `path`, described by `meta` from `symlink_metadata`, is a link or an
/// unconfirmed reparse point. A Cloud Files tag is not a link; every other reparse point is, and a
/// tag that cannot be read stays protected like a link.
pub(crate) fn metadata_is_link(path: &Path, meta: &std::fs::Metadata) -> bool {
    #[cfg(test)]
    if let Some(link) = synthetic_is_link(path) {
        return link;
    }
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0 {
            return false;
        }
        match path_attribute_tag(path) {
            Some((attributes, tag)) if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 => {
                reparse_point_is_link(attributes, tag)
            }
            // The entry changed or could not be read after the metadata: do not confirm it as safe.
            _ => true,
        }
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
}

/// The same classification for a handle already opened with `FILE_FLAG_OPEN_REPARSE_POINT`. Used by
/// identity checks so the tag and the directory identity come from the same open object.
pub(crate) fn handle_is_link(path: &Path, file: &std::fs::File, meta: &std::fs::Metadata) -> bool {
    #[cfg(test)]
    if let Some(link) = synthetic_is_link(path) {
        return link;
    }
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        let _ = meta;
        match file_attribute_tag(file) {
            Some((attributes, tag)) if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 => {
                reparse_point_is_link(attributes, tag)
            }
            Some(_) => false,
            // A target whose tag cannot be read is never confirmed as a plain folder.
            None => true,
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (path, file);
        false
    }
}

/// Test-only synthetic reparse metadata. Rules live in the runtime cache guard's process-wide hook,
/// keyed by their exact temporary paths, so the runtime downloader's worker threads see the same
/// classification the test placed on its cache path while parallel tests stay isolated.
#[cfg(test)]
pub(crate) mod testing {
    use std::cell::Cell;
    use std::path::Path;

    pub(crate) use plinth_runtime::cache_guard::SyntheticReparse;

    thread_local! {
        static CONTENT_READS: Cell<usize> = const { Cell::new(0) };
    }

    /// Test-only observable count of cached-archive content opens/reads by the install precheck.
    /// Metadata queries never count; a Cloud Files placeholder refused before content access must
    /// leave this at zero.
    pub(crate) fn reset_content_reads() {
        CONTENT_READS.with(|n| n.set(0));
    }

    pub(crate) fn content_reads() -> usize {
        CONTENT_READS.with(|n| n.get())
    }

    pub(crate) fn note_content_read() {
        CONTENT_READS.with(|n| n.set(n.get().saturating_add(1)));
    }

    /// Runs `f` with a synthetic classification rule shared with the runtime cache guard.
    pub(crate) fn with_rule<R>(
        rule: impl Fn(&Path) -> Option<SyntheticReparse> + Send + Sync + 'static,
        f: impl FnOnce() -> R,
    ) -> R {
        plinth_runtime::cache_guard::test_hooks::with_rule(rule, f)
    }

    /// Marks exactly `path` as a reparse point with synthetic `tag` while `f` runs.
    pub(crate) fn with_tag<R>(path: &Path, tag: u32, f: impl FnOnce() -> R) -> R {
        let target = path.to_path_buf();
        with_rule(move |p| (p == target).then_some(SyntheticReparse::Tag(tag)), f)
    }

    /// Marks exactly `path` as a synthetic Cloud Files placeholder with explicit file attributes,
    /// without touching any real sync provider or filesystem reparse point.
    pub(crate) fn with_tag_attributes<R>(path: &Path, tag: u32, attributes: u32, f: impl FnOnce() -> R) -> R {
        let target = path.to_path_buf();
        with_rule(move |p| (p == target).then_some(SyntheticReparse::TagWithAttributes { tag, attributes }), f)
    }

    /// Marks exactly `path` as a Cloud Files placeholder whose content is not fully local (so a
    /// content read may call the provider). Only synthetic metadata is used.
    pub(crate) fn with_remote_placeholder<R>(path: &Path, tag: u32, f: impl FnOnce() -> R) -> R {
        with_tag_attributes(
            path,
            tag,
            super::FILE_ATTRIBUTE_REPARSE_POINT | super::FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
            f,
        )
    }

    /// Marks exactly `path` as a reparse point whose tag cannot be read while `f` runs.
    pub(crate) fn with_unreadable<R>(path: &Path, f: impl FnOnce() -> R) -> R {
        let target = path.to_path_buf();
        with_rule(move |p| (p == target).then_some(SyntheticReparse::Unreadable), f)
    }

    pub(crate) fn lookup(path: &Path) -> Option<SyntheticReparse> {
        plinth_runtime::cache_guard::test_hooks::lookup(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TAG_CLOUD: u32 = 0x9000_001A;
    const TAG_CLOUD_F: u32 = 0x9000_F01A;
    const TAG_ONEDRIVE: u32 = 0x8000_0021;
    const TAG_MOUNT_POINT: u32 = 0xA000_0003;
    const TAG_SYMLINK: u32 = 0xA000_000C;
    const TAG_WOF: u32 = 0x8000_0017;
    const TAG_AF_UNIX: u32 = 0x8000_0023;
    const TAG_APPEXECLINK: u32 = 0x8000_000B;
    const REPARSE: u32 = 0x400;

    #[test]
    fn synthetic_tag_matrix_distinguishes_cloud_files_from_links_and_unknown_tags() {
        // All Cloud/Cloud_1..F and OneDrive tags are non-name-surrogate Cloud Files markers: ordinary entries.
        for n in 0..=0xFu32 {
            let tag = TAG_CLOUD | (n << 12);
            assert!(!reparse_point_is_link(REPARSE, tag), "Cloud tag {tag:#010x} must not be treated as a link");
        }
        assert!(!reparse_point_is_link(REPARSE, TAG_CLOUD_F));
        assert!(!reparse_point_is_link(REPARSE, TAG_ONEDRIVE));
        // No reparse attribute is a regular entry whatever tag value a caller passes.
        assert!(!reparse_point_is_link(0, TAG_CLOUD));
        assert!(!reparse_point_is_link(0, TAG_MOUNT_POINT));

        // Junctions and symbolic links redirect paths and stay links.
        assert!(reparse_point_is_link(REPARSE, TAG_MOUNT_POINT));
        assert!(reparse_point_is_link(REPARSE, TAG_SYMLINK));
        // Unknown non-surrogate tags (WOF, AF_UNIX, app execution aliases, arbitrary) stay conservatively protected.
        for tag in [TAG_WOF, TAG_AF_UNIX, TAG_APPEXECLINK, 0x8000_0001, 0xC000_0001, 0] {
            assert!(reparse_point_is_link(REPARSE, tag), "unknown/unsupported tag {tag:#010x} must stay protected");
        }
        // A cloud-looking value with the name-surrogate bit set is not accepted as a Cloud Files marker.
        assert!(reparse_point_is_link(REPARSE, TAG_CLOUD | IO_REPARSE_TAG_NAME_SURROGATE));
        // A cloud tag with extra unrelated bits is not one of the known Cloud tags.
        assert!(reparse_point_is_link(REPARSE, TAG_CLOUD | 0x0001_0000));
    }

    #[cfg(windows)]
    fn make_junction(link: &Path, target: &Path) -> bool {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("cmd")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(link)
            .arg(target)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    #[cfg(unix)]
    fn make_junction(link: &Path, target: &Path) -> bool {
        std::os::unix::fs::symlink(target, link).is_ok()
    }

    #[cfg(not(any(windows, unix)))]
    fn make_junction(_link: &Path, _target: &Path) -> bool {
        false
    }

    #[test]
    fn a_real_junction_or_symlink_is_classified_as_a_link() {
        let t = tempfile::tempdir().unwrap();
        let target = t.path().join("target");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("keep.txt"), b"target keep").unwrap();
        let link = t.path().join("link");
        if !make_junction(&link, &target) {
            eprintln!("skipping: this system could not make a directory link");
            return;
        }
        let meta = std::fs::symlink_metadata(&link).unwrap();
        assert!(metadata_is_link(&link, &meta), "a real junction or symlink is a link");
        #[cfg(windows)]
        if let Ok(file) = open_for_classification(&link) {
            // On Windows the handle is opened on the reparse point itself, so its tag is read and refused.
            let handle_meta = file.metadata().unwrap();
            assert!(handle_is_link(&link, &file, &handle_meta));
        }
        assert_eq!(std::fs::read(target.join("keep.txt")).unwrap(), b"target keep");
    }

    fn open_for_classification(path: &Path) -> std::io::Result<std::fs::File> {
        let mut open = std::fs::OpenOptions::new();
        open.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            open.custom_flags(0x0200_0000 | 0x0020_0000); // FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT
        }
        open.open(path)
    }

    #[cfg(windows)]
    #[test]
    fn a_real_junction_at_a_long_windows_path_is_classified_as_a_link() {
        let t = tempfile::tempdir().unwrap();
        let mut long = t.path().join("long-junction");
        for i in 0..8 {
            long.push(format!("segment-{i}-{}", "y".repeat(24)));
        }
        std::fs::create_dir_all(&long).unwrap();
        let target = t.path().join("target");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("keep.txt"), b"target keep long").unwrap();
        let link = long.join("link");
        assert!(link.as_os_str().len() > 260, "the junction must be at a long Windows path: {}", link.display());
        if !make_junction(&link, &target) {
            eprintln!("skipping: this system could not make a long-path junction");
            return;
        }
        let meta = std::fs::symlink_metadata(&link).unwrap();
        assert!(metadata_is_link(&link, &meta), "a real long-path junction is a link");
        if let Ok(file) = open_for_classification(&link) {
            let handle_meta = file.metadata().unwrap();
            assert!(handle_is_link(&link, &file, &handle_meta));
        }
        assert_eq!(std::fs::read(target.join("keep.txt")).unwrap(), b"target keep long");
    }

    #[test]
    fn synthetic_cloud_tags_are_not_links_while_unknown_and_unreadable_tags_stay_protected() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("cloud-placeholder-folder");
        std::fs::create_dir_all(&dir).unwrap();
        let meta = std::fs::symlink_metadata(&dir).unwrap();
        assert!(!metadata_is_link(&dir, &meta), "a real plain folder is not a link");

        for tag in [TAG_CLOUD, TAG_CLOUD_F, TAG_ONEDRIVE] {
            testing::with_tag(&dir, tag, || {
                assert!(!metadata_is_link(&dir, &meta), "synthetic cloud tag {tag:#010x} must not be a link");
                let file = open_for_classification(&dir).unwrap();
                let handle_meta = file.metadata().unwrap();
                assert!(!handle_is_link(&dir, &file, &handle_meta), "handle with synthetic cloud tag {tag:#010x}");
            });
        }
        for tag in [TAG_MOUNT_POINT, TAG_SYMLINK, TAG_WOF, TAG_AF_UNIX, 0x8000_9999] {
            testing::with_tag(&dir, tag, || {
                assert!(metadata_is_link(&dir, &meta), "synthetic protected tag {tag:#010x} must be a link");
                let file = open_for_classification(&dir).unwrap();
                let handle_meta = file.metadata().unwrap();
                assert!(handle_is_link(&dir, &file, &handle_meta), "handle with synthetic protected tag {tag:#010x}");
            });
        }
        testing::with_unreadable(&dir, || {
            assert!(metadata_is_link(&dir, &meta), "an unreadable tag cannot be confirmed as safe");
            let file = open_for_classification(&dir).unwrap();
            let handle_meta = file.metadata().unwrap();
            assert!(handle_is_link(&dir, &file, &handle_meta), "handle with unreadable tag");
        });
        assert_eq!(std::fs::symlink_metadata(&dir).unwrap().is_dir(), true);
    }
}
