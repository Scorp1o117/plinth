//! Safe archive extraction for the installers: zip and tar.gz, with every entry checked before it
//! is written. Entries that are absolute, climb out with `..`, or are links are refused (a
//! downloaded archive is never allowed to write outside its target folder).

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use plinth_runtime::budget::{Budget, Tally};

use crate::adapter::{Progress, ProgressEvent};
use crate::error::{Error, IoContext, Result};

#[cfg(test)]
static TAR_SIZING_PASSES: AtomicU64 = AtomicU64::new(0);

/// Counts the bytes read from the archive, for progress.
struct Counting<R> {
    inner: R,
    n: Arc<AtomicU64>,
}

impl<R: Read> Read for Counting<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let k = self.inner.read(buf)?;
        self.n.fetch_add(k as u64, Ordering::Relaxed);
        Ok(k)
    }
}

struct CancelRead<'a, R> {
    inner: R,
    sink: &'a dyn Progress,
}

impl<R: Read> Read for CancelRead<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.sink.cancelled() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                "cancelled",
            ));
        }
        self.inner.read(buf)
    }
}

#[derive(Clone, Copy)]
struct RetryMark(Duration);

impl RetryMark {
    fn since(self, earlier: RetryMark) -> Duration {
        self.0.saturating_sub(earlier.0)
    }
}

struct RetryClock {
    base: Instant,
}

impl RetryClock {
    fn new() -> Self {
        RetryClock { base: Instant::now() }
    }

    fn now(&self) -> RetryMark {
        #[cfg(test)]
        if let Some(now) = test_clock::current() {
            return RetryMark(now);
        }
        RetryMark(self.base.elapsed())
    }
}

#[cfg(test)]
mod test_clock {
    use std::cell::Cell;
    use std::time::Duration;

    thread_local! {
        static NOW: Cell<Option<Duration>> = const { Cell::new(None) };
    }

    pub(super) fn current() -> Option<Duration> {
        NOW.with(|now| now.get())
    }

    pub(super) fn set(now: Duration) {
        NOW.with(|slot| slot.set(Some(now)));
    }

    pub(super) fn clear() {
        NOW.with(|slot| slot.set(None));
    }
}

struct Ticker<'a> {
    task: String,
    total: u64,
    last: Instant,
    sink: &'a dyn Progress,
}

impl<'a> Ticker<'a> {
    fn new(task: &str, total: u64, sink: &'a dyn Progress) -> Self {
        Ticker { task: task.to_string(), total, last: Instant::now() - Duration::from_secs(1), sink }
    }

    fn tick(&mut self, done: u64, msg: Option<&str>) -> Result<()> {
        if self.sink.cancelled() {
            return Err(Error::Cancelled);
        }
        if self.last.elapsed() >= Duration::from_millis(250) {
            self.last = Instant::now();
            self.sink.event(ProgressEvent { task: self.task.clone(), done_bytes: done.min(self.total), total_bytes: Some(self.total), message: msg.map(str::to_string) });
        }
        Ok(())
    }
}

/// Is `target` (a symlink a tar entry inside `dest` would create) still inside `dest`?
///
/// The entry's own folder and the target are resolved lexically (`..` climbs, `.` stays): a target that stays under
/// `dest` — including a relative one like `libggml.so -> libggml.so.1` or `python -> python3.12` — is safe; an absolute
/// target, or one that climbs out, is not. Lexical is enough here because every parent below `dest` is a real folder the
/// extraction made itself, never a symlink it created (a symlinked folder entry is refused below before it can be a parent).
pub(crate) fn symlink_stays_inside(dest: &Path, entry: &Path, target: &Path) -> bool {
    if target.is_absolute() {
        return false;
    }
    // the components of `dest` pushed through the entry's folder and the target, without leaving through `..`
    let mut push = |p: &Path, depth: &mut usize| -> bool {
        for c in p.components() {
            match c {
                Component::Normal(_) => *depth += 1,
                Component::CurDir | Component::RootDir | Component::Prefix(_) => {}
                Component::ParentDir => {
                    if *depth == 0 {
                        return false;
                    }
                    *depth -= 1;
                }
            }
        }
        true
    };
    let mut d = dest.components().count();
    if entry.parent().is_some_and(|p| !push(p, &mut d)) {
        return false;
    }
    push(target, &mut d) && d >= dest.components().count()
}

fn safe_relative(p: &Path) -> bool {
    p.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir)) && p.components().next().is_some()
}

/// Extracts the entries of a zip for which `map` returns a path. `map` gets the entry name with
/// forward slashes and returns where the entry goes below `dest` (`None` skips it).
/// Returns the number of bytes written.
///
/// With a `budget` (`PLINTH_MAX_NEW_BYTES`) the bytes the selected entries need are asked for
/// before the first file is created, every write is counted, and the run stops with an error as
/// soon as the budget is gone. On any error the bytes counted for this archive are given back,
/// because the caller removes the half-unpacked folder.
pub fn extract_zip(archive: &Path, dest: &Path, map: &dyn Fn(&str) -> Option<PathBuf>, task: &str, sink: &dyn Progress, budget: Option<&Budget>) -> Result<u64> {
    let bad = |reason: String| Error::Archive { archive: archive.to_path_buf(), reason };
    let mut z = zip::ZipArchive::new(File::open(archive).at(archive)?).map_err(|e| bad(e.to_string()))?;
    let total: u64 = (0..z.len()).filter_map(|i| z.by_index_raw(i).ok().map(|f| f.size())).sum();
    let tally: Option<Tally> = match budget {
        Some(b) => {
            let planned: u64 = (0..z.len())
                .filter_map(|i| {
                    let f = z.by_index_raw(i).ok()?;
                    if f.is_dir() {
                        return None;
                    }
                    let name = f.enclosed_name()?.to_string_lossy().replace('\\', "/");
                    map(&name).map(|_| f.size())
                })
                .sum();
            Some(b.begin(task, planned)?)
        }
        None => None,
    };
    let result = (|| -> Result<u64> {
    let mut tick = Ticker::new(task, total, sink);
    let retry_clock = RetryClock::new();
    let mut completed = 0u64;
    let mut buf = vec![0u8; 1 << 20];
    for i in 0..z.len() {
        let mut retry_started: Option<RetryMark> = None;
        let mut counted_for_entry = 0u64;
        let entry_written;
        loop {
            if sink.cancelled() {
                return Err(Error::Cancelled);
            }
            let attempt = (|| -> Result<u64> {
                let mut f = z.by_index(i).map_err(|e| bad(e.to_string()))?;
                if f.unix_mode().is_some_and(|m| m & 0o170000 == 0o120000) {
                    return Err(bad(format!("entry {:?} is a link", f.name())));
                }
                // enclosed_name rejects absolute paths and `..`
                let Some(name) = f.enclosed_name() else {
                    return Err(bad(format!("entry {:?} points outside the target folder", f.name())));
                };
                if f.is_dir() {
                    return Ok(0);
                }
                let name = name.to_string_lossy().replace('\\', "/");
                let Some(rel) = map(&name) else { return Ok(0) };
                if !safe_relative(&rel) {
                    return Err(bad(format!("entry {name:?} maps to an unsafe path {}", rel.display())));
                }
                let out = dest.join(&rel);
                if let Some(p) = out.parent() {
                    std::fs::create_dir_all(p).at(p)?;
                }
                let mut o = File::create(&out).at(&out)?;
                let mut attempt_written = 0u64;
                loop {
                    let n = f.read(&mut buf).at(&out)?;
                    if n == 0 {
                        break;
                    }
                    o.write_all(&buf[..n]).at(&out)?;
                    attempt_written += n as u64;
                    if attempt_written > counted_for_entry {
                        let fresh = attempt_written - counted_for_entry;
                        if let Some(t) = &tally {
                            t.wrote(fresh)?;
                        }
                        counted_for_entry = attempt_written;
                    }
                    tick.tick(completed + counted_for_entry.max(attempt_written), Some(&name))?;
                }
                o.flush().at(&out)?;
                Ok(attempt_written)
            })();
            match attempt {
                Ok(n) => {
                    entry_written = n;
                    break;
                }
                Err(Error::Io { path, source }) if crate::fsretry::is_in_use(&source) => {
                    if sink.cancelled() {
                        return Err(Error::Cancelled);
                    }
                    let now = retry_clock.now();
                    let started = *retry_started.get_or_insert(now);
                    if now.since(started) >= crate::fsretry::SETTLE {
                        let os_error = source.raw_os_error();
                        return Err(Error::InstallWrite {
                            operation: task.to_string(),
                            path,
                            os_error,
                            source: crate::fsretry::with_in_use_explanation(source),
                        });
                    }
                    // Wait for a short-lived scanner/process holding the file, in small steps so cancellation stays prompt.
                    let mut left = Duration::from_millis(100);
                    while !left.is_zero() {
                        if sink.cancelled() {
                            return Err(Error::Cancelled);
                        }
                        let step = left.min(Duration::from_millis(10));
                        std::thread::sleep(step);
                        left = left.saturating_sub(step);
                    }
                }
                Err(e) => return Err(e),
            }
        }
        completed += entry_written;
    }
    sink.event(ProgressEvent { task: task.to_string(), done_bytes: total, total_bytes: Some(total), message: None });
    Ok(completed)
    })();
    match &result {
        Ok(written) => {
            if let Some(t) = &tally {
                if let Err(error) = t.charge_path(dest, *written) {
                    t.refund();
                    return Err(error.into());
                }
            }
        }
        Err(_) => {
            if let Some(t) = &tally {
                t.refund();
            }
        }
    }
    result
}

/// The same size reading over an already opened cache handle (the install precheck opens it with
/// no-recall flags after classifying it local). Resets the file to the start for any fallback zip
/// scan when the bytes are not gzip.
pub(crate) fn unpacked_size_from_file(file: &mut File) -> Option<u64> {
    use std::io::{Seek, SeekFrom};
    #[cfg(test)]
    crate::reparse::testing::note_content_read();
    let packed = file.metadata().ok()?.len();
    let mut magic = [0u8; 2];
    if file.read_exact(&mut magic).is_err() || magic != [0x1f, 0x8b] {
        let _ = file.seek(SeekFrom::Start(0));
        return None;
    }
    file.seek(SeekFrom::Start(0)).ok()?;
    let mut d = flate2::read::MultiGzDecoder::new(&mut *file);
    let total = std::io::copy(&mut d, &mut std::io::sink()).ok()?;
    Some(total.max(packed))
}

/// What an archive takes on the disk once it is unpacked, from its own bytes: every gzip member
/// decoded and counted for a `.tar.gz` (at least the compressed size, for the archives that are
/// over 4 GiB). `None` for anything else (a zip keeps no total of its files where it can be read
/// for nothing): the caller then falls back to a guess of its own.
pub(crate) fn unpacked_size(archive: &Path) -> Option<u64> {
    let mut file = File::open(archive).ok()?;
    unpacked_size_from_file(&mut file)
}

/// `e` and every error below it in the `source()` chain. `tar` wraps the failure of a write in a
/// `TarError` whose own `Display` is only "failed to unpack `<name>` into `<path>`": the reason the
/// write failed (a full disk: os error 112, access denied: os error 5) stays in its `source()`, and
/// losing it leaves a person with a log that says nothing about the disk (issue #34).
fn with_sources(e: &(dyn std::error::Error + 'static)) -> String {
    let mut text = e.to_string();
    let mut cause = e.source();
    while let Some(c) = cause {
        let t = c.to_string();
        if !t.is_empty() && !text.contains(&t) {
            text.push_str(": ");
            text.push_str(&t);
        }
        cause = c.source();
    }
    text
}

/// Extracts a whole `.tar.gz` below `dest`. `budget` works as for [`extract_zip`]; the size to
/// ask for is the sum of every member, decoded from the archive itself (at least the compressed
/// size, for archives of 4 GiB or more). An entry is counted before it is written.
///
/// Every gzip member is decoded, not only the first: the engine packages on the hub are cut into
/// one member per 4 MiB block, and an entry's bytes run across the boundaries (issues #34, #49).
pub fn extract_tar_gz(archive: &Path, dest: &Path, task: &str, sink: &dyn Progress, budget: Option<&Budget>) -> Result<u64> {
    extract_tar_gz_mapped(archive, dest, task, sink, budget, &|p| Some(p.to_path_buf()))
}

/// [`extract_tar_gz`] with every entry remapped below `dest` (the unit tests' flat variant is
/// the one llama.cpp's nested tarballs use: one top folder stripped).
pub fn extract_tar_gz_flat(archive: &Path, dest: &Path, task: &str, sink: &dyn Progress, budget: Option<&Budget>) -> Result<u64> {
    extract_tar_gz_mapped(archive, dest, task, sink, budget, &|p| {
        let mut it = p.components();
        let _ = it.next(); // the one top folder
        let rest: PathBuf = it.collect();
        (!rest.as_os_str().is_empty()).then_some(rest)
    })
}

fn extract_tar_gz_mapped(archive: &Path, dest: &Path, task: &str, sink: &dyn Progress, budget: Option<&Budget>, map: &dyn Fn(&Path) -> Option<PathBuf>) -> Result<u64> {
    let bad = |reason: String| Error::Archive { archive: archive.to_path_buf(), reason };
    let size = std::fs::metadata(archive).at(archive)?.len();
    // Account for the regular file payload the extractor will actually write,
    // not the inflated tar stream's headers and padding. Only a budgeted run
    // needs this sizing pass; without a budget it would be an unused extra
    // decompression that cannot be cancelled.
    let tally: Option<Tally> = match budget {
        Some(b) => {
            #[cfg(test)]
            TAR_SIZING_PASSES.fetch_add(1, Ordering::SeqCst);
            if sink.cancelled() {
                return Err(Error::Cancelled);
            }
            let planned = {
                let file = File::open(archive).at(archive)?;
                let mut tar = tar::Archive::new(flate2::read::MultiGzDecoder::new(
                    CancelRead { inner: file, sink },
                ));
                let mut planned = 0u64;
                let entries = match tar.entries() {
                    Ok(entries) => entries,
                    Err(error) => {
                        if sink.cancelled() {
                            return Err(Error::Cancelled);
                        }
                        return Err(bad(error.to_string()));
                    }
                };
                for entry in entries {
                    let mut entry = match entry {
                        Ok(entry) => entry,
                        Err(error) => {
                            if sink.cancelled() {
                                return Err(Error::Cancelled);
                            }
                            return Err(bad(error.to_string()));
                        }
                    };
                    if sink.cancelled() {
                        return Err(Error::Cancelled);
                    }
                    let kind = entry.header().entry_type();
                    if !kind.is_file() {
                        continue;
                    }
                    let path = entry.path().map_err(|e| bad(e.to_string()))?.into_owned();
                    if !safe_relative(&path) {
                        return Err(bad(format!("entry {} points outside the target folder", path.display())));
                    }
                    let Some(rel) = map(&path) else { continue };
                    if !safe_relative(&rel) {
                        return Err(bad(format!("entry {} maps to an unsafe path {}", path.display(), rel.display())));
                    }
                    planned = planned.saturating_add(entry.size());
                }
                if sink.cancelled() {
                    return Err(Error::Cancelled);
                }
                planned
            };
            Some(b.begin(task, planned)?)
        }
        None => None,
    };
    let result = (|| -> Result<u64> {
    let counter = Arc::new(AtomicU64::new(0));
    let file = Counting { inner: File::open(archive).at(archive)?, n: counter.clone() };
    let mut tar = tar::Archive::new(flate2::read::MultiGzDecoder::new(file));
    let mut tick = Ticker::new(task, size, sink);
    let mut written = 0u64;
    for entry in tar.entries().map_err(|e| bad(e.to_string()))? {
        let mut entry = entry.map_err(|e| bad(e.to_string()))?;
        let kind = entry.header().entry_type();
        let path = entry.path().map_err(|e| bad(e.to_string()))?.into_owned();
        if kind.is_hard_link() {
            return Err(bad(format!("entry {} is a hard link", path.display())));
        }
        if kind.is_symlink() {
            // Linux packages are full of in-tree links (llama.cpp's `libggml.so -> libggml.so.1`, the bundled
            // CPython's `python -> python3.12`): they are created only when the target stays inside `dest`, so a link
            // can never point an engine at a file outside the folder Plinth unpacked it into. Symlink support is
            // Unix-only (`std::os::unix::fs::symlink`); on Windows a link entry is refused as it was before.
            if !safe_relative(&path) {
                return Err(bad(format!("entry {} points outside the target folder", path.display())));
            }
            let Some(rel) = map(&path) else { continue };
            #[cfg(unix)]
            {
                let target = entry.header().link_name().map_err(|e| bad(e.to_string()))?.map(|t| t.into_owned()).ok_or_else(|| bad(format!("entry {} has no link target", path.display())))?;
                if !symlink_stays_inside(dest, &rel, &target) {
                    return Err(bad(format!("entry {} is a link to {} outside the target folder", path.display(), target.display())));
                }
                let out = dest.join(&rel);
                if let Some(p) = out.parent() {
                    std::fs::create_dir_all(p).at(p)?;
                }
                if out.symlink_metadata().is_ok() {
                    let _ = std::fs::remove_file(&out);
                }
                std::os::unix::fs::symlink(&target, &out).map_err(|e| bad(format!("{}: {e}", path.display())))?;
                tick.tick(counter.load(Ordering::Relaxed), Some(&path.to_string_lossy()))?;
                continue;
            }
            #[cfg(not(unix))]
            return Err(bad(format!("entry {} is a link", path.display())));
        }
        if !(kind.is_file() || kind.is_dir()) {
            continue;
        }
        if !safe_relative(&path) {
            return Err(bad(format!("entry {} points outside the target folder", path.display())));
        }
        if kind.is_dir() {
            continue;
        }
        let Some(rel) = map(&path) else { continue };
        if !safe_relative(&rel) {
            return Err(bad(format!("entry {} maps to an unsafe path {}", path.display(), rel.display())));
        }
        let out = dest.join(&rel);
        if let Some(p) = out.parent() {
            std::fs::create_dir_all(p).at(p)?;
        }
        if let Some(t) = &tally {
            t.wrote(entry.size())?;
        }
        // the target path, tar's own words, and the OS error underneath them
        #[cfg(unix)]
        {
            // Archives made under a restrictive umask can carry files without the owner-write bit; tar's
            // `unpack` creates the file with the header's mode and cannot open it for writing, so the file
            // is written by hand here with the owner-write bit added (the executable bits the archive
            // carries are kept). The error keeps tar's own wording and the OS error underneath it.
            let mode = entry.header().mode().unwrap_or(0o644);
            let mut f = std::fs::File::create(&out).map_err(|e| bad(format!("{}: {}", path.display(), with_sources(&e))))?;
            let size = std::io::copy(&mut entry, &mut f).map_err(|e| bad(format!("{}: {}", path.display(), with_sources(&e))))?;
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&out, std::fs::Permissions::from_mode((mode & 0o777) | 0o200));
            if size != entry.size() {
                return Err(bad(format!("entry {} is truncated", path.display())));
            }
        }
        #[cfg(not(unix))]
        entry.unpack(&out).map_err(|e| bad(format!("{}: {}", path.display(), with_sources(&e))))?;
        written += entry.size();
        tick.tick(counter.load(Ordering::Relaxed), Some(&path.to_string_lossy()))?;
    }
    sink.event(ProgressEvent { task: task.to_string(), done_bytes: size, total_bytes: Some(size), message: None });
    Ok(written)
    })();
    match &result {
        Ok(written) => {
            if let Some(t) = &tally {
                if let Err(error) = t.charge_path(dest, *written) {
                    t.refund();
                    return Err(error.into());
                }
            }
        }
        Err(_) => {
            if let Some(t) = &tally {
                t.refund();
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::NoProgress;
    use std::io::Write;

    fn make_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let mut w = zip::ZipWriter::new(File::create(path).unwrap());
        let o = zip::write::SimpleFileOptions::default();
        for (n, b) in entries {
            w.start_file(*n, o).unwrap();
            w.write_all(b).unwrap();
        }
        w.finish().unwrap();
    }

    #[test]
    fn zip_entries_are_mapped_and_filtered() {
        let t = tempfile::tempdir().unwrap();
        let z = t.path().join("a.zip");
        make_zip(&z, &[("top/serve/a.py", b"a"), ("top/tools/test_x.py", b"t"), ("top/README", b"r")]);
        let out = t.path().join("out");
        let map = |n: &str| -> Option<PathBuf> {
            let rest = n.split_once('/')?.1;
            (rest.starts_with("serve/") || rest.starts_with("tools/")).then(|| PathBuf::from(rest)).filter(|p| !p.to_string_lossy().contains("test_"))
        };
        let n = extract_zip(&z, &out, &map, "t", &NoProgress, None).unwrap();
        assert_eq!(n, 1);
        assert_eq!(std::fs::read(out.join("serve/a.py")).unwrap(), b"a");
        assert!(!out.join("tools/test_x.py").exists() && !out.join("README").exists());
    }

    #[test]
    fn a_zip_that_climbs_out_is_refused() {
        let t = tempfile::tempdir().unwrap();
        let z = t.path().join("evil.zip");
        make_zip(&z, &[("../evil.txt", b"x")]);
        let e = extract_zip(&z, &t.path().join("out"), &|n| Some(PathBuf::from(n)), "t", &NoProgress, None).unwrap_err();
        assert!(matches!(e, Error::Archive { .. }), "{e}");
        assert!(!t.path().join("evil.txt").exists());
    }

    #[test]
    fn a_mapping_that_climbs_out_is_refused() {
        let t = tempfile::tempdir().unwrap();
        let z = t.path().join("a.zip");
        make_zip(&z, &[("a.txt", b"x")]);
        let e = extract_zip(&z, &t.path().join("out"), &|_| Some(PathBuf::from("../escape.txt")), "t", &NoProgress, None).unwrap_err();
        assert!(matches!(e, Error::Archive { .. }), "{e}");
    }

    fn make_tgz(path: &Path, build: impl FnOnce(&mut tar::Builder<flate2::write::GzEncoder<File>>)) {
        let gz = flate2::write::GzEncoder::new(File::create(path).unwrap(), flate2::Compression::fast());
        let mut b = tar::Builder::new(gz);
        build(&mut b);
        b.into_inner().unwrap().finish().unwrap();
    }

    /// A tar byte stream made of `files`, in memory.
    fn tar_of(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let mut b = tar::Builder::new(Vec::new());
        for (name, data) in files {
            let mut h = tar::Header::new_gnu();
            h.set_size(data.len() as u64);
            h.set_mode(0o644);
            h.set_cksum();
            b.append_data(&mut h, *name, data.as_slice()).unwrap();
        }
        b.into_inner().unwrap()
    }

    /// A `.tar.gz` of several gzip members: the tar stream is cut at `cuts` and each piece is
    /// compressed as its own member, appended to the same file (what the hub's engine packages are).
    fn make_multi_member_tgz(path: &Path, tar: &[u8], cuts: &[usize]) {
        let mut ends = cuts.to_vec();
        ends.push(tar.len());
        let mut f = File::create(path).unwrap();
        let mut start = 0;
        for end in ends {
            let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            gz.write_all(&tar[start..end]).unwrap();
            f.write_all(&gz.finish().unwrap()).unwrap();
            start = end;
        }
        f.flush().unwrap();
    }

    #[test]
    fn tar_gz_extracts_files_and_refuses_links() {
        let t = tempfile::tempdir().unwrap();
        let ok = t.path().join("ok.tar.gz");
        make_tgz(&ok, |b| {
            let mut h = tar::Header::new_gnu();
            h.set_size(3);
            h.set_mode(0o644);
            h.set_cksum();
            b.append_data(&mut h, "licenses/a.txt", &b"abc"[..]).unwrap();
        });
        let out = t.path().join("out");
        assert_eq!(extract_tar_gz(&ok, &out, "t", &NoProgress, None).unwrap(), 3);
        assert_eq!(std::fs::read(out.join("licenses/a.txt")).unwrap(), b"abc");

        let link = t.path().join("link.tar.gz");
        make_tgz(&link, |b| {
            let mut h = tar::Header::new_gnu();
            h.set_entry_type(tar::EntryType::Symlink);
            h.set_size(0);
            h.set_cksum();
            b.append_link(&mut h, "l", "../../target").unwrap();
        });
        let e = extract_tar_gz(&link, &t.path().join("out2"), "t", &NoProgress, None).unwrap_err();
        assert!(e.to_string().contains("link"), "{e}");
    }

    /// Issue #34: the entry cannot be written and the message said only "failed to unpack". tar keeps
    /// the write's own error in `source()`; both layers must be in the message, plus the target path.
    /// The failure is made where any platform refuses it: a folder stands where the entry's file goes.
    #[test]
    fn a_failed_unpack_keeps_the_os_error_of_the_write() {
        let t = tempfile::tempdir().unwrap();
        let tgz = t.path().join("a.tar.gz");
        make_tgz(&tgz, |b| {
            let mut h = tar::Header::new_gnu();
            h.set_size(5);
            h.set_mode(0o644);
            h.set_cksum();
            b.append_data(&mut h, "blocked.bin", &b"hello"[..]).unwrap();
        });
        let out = t.path().join("out");
        std::fs::create_dir_all(out.join("blocked.bin")).unwrap();

        // what tar says by itself, and what the write's own error underneath it says
        let mut raw = tar::Archive::new(flate2::read::GzDecoder::new(File::open(&tgz).unwrap()));
        let mut entry = raw.entries().unwrap().next().unwrap().unwrap();
        let write_error = entry.unpack(out.join("blocked.bin")).unwrap_err();
        let tar_layer = write_error.to_string();
        // `io::Error`'s own `source()` skips tar's wrapper for the write's error, so the last link of the chain is walked to
        let mut cause = std::error::Error::source(&write_error).expect("tar keeps the write's error");
        let os_layer = loop {
            match cause.source() {
                Some(next) => cause = next,
                None => break cause.to_string(),
            }
        };
        if cfg!(windows) {
            assert!(!tar_layer.contains(&os_layer), "tar's own message says nothing about the reason the write failed: {tar_layer}");
        }

        let msg = extract_tar_gz(&tgz, &out, "t", &NoProgress, None).unwrap_err().to_string();
        if cfg!(windows) {
            assert!(msg.contains(&tar_layer), "tar's message is kept: {msg}");
        }
        assert!(msg.contains(&os_layer), "the reason the write failed must be in the message: {msg}");
        assert!(msg.contains("blocked.bin"), "the entry's path is kept: {msg}");
        assert!(msg.starts_with("unpacking ") && msg.contains("failed: "), "the archive is still named: {msg}");
    }

    /// Issues #34, #49: the engine packages on the hub are one gzip member per 4 MiB block (278 of
    /// them for 0.1.77, 496 for its CUDA12 sibling), and an entry's bytes run across the member
    /// boundaries. A decoder that stops at the end of the first member ends inside a file, and that
    /// file cannot be unpacked; every member must be decoded.
    #[test]
    fn a_tar_gz_of_many_gzip_members_unpacks_whole() {
        let t = tempfile::tempdir().unwrap();
        let big: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
        let files: Vec<(&str, Vec<u8>)> = vec![
            ("BUILD.json", br#"{"engine":"strata","release":"0.1.77"}"#.to_vec()),
            ("cuda/cublas64_13.dll", big),
            ("licenses/a.txt", b"licence".to_vec()),
        ];
        let tar = tar_of(&files);

        // where the big entry's data starts in the tar stream, so a boundary can be put inside it
        let mut data_at = 0usize;
        let mut a = tar::Archive::new(tar.as_slice());
        for e in a.entries().unwrap() {
            let e = e.unwrap();
            if e.path().unwrap().to_string_lossy().ends_with("cublas64_13.dll") {
                data_at = e.raw_file_position() as usize;
            }
        }
        assert!(data_at > 0, "the entry holding the data was found");
        // two boundaries inside the big file's data: the first member holds all of `BUILD.json` and
        // the beginning of `cublas64_13.dll`, so that is the entry whose bytes cross a member
        let cuts = [data_at + 100_000, data_at + 200_000];
        assert!(cuts[0] < cuts[1] && cuts[1] < tar.len(), "the cut points are inside the stream");
        let tgz = t.path().join("engine.tar.gz");
        make_multi_member_tgz(&tgz, &tar, &cuts);

        let out = t.path().join("out");
        let n = extract_tar_gz(&tgz, &out, "t", &NoProgress, None).unwrap();
        assert_eq!(n, files.iter().map(|(_, b)| b.len() as u64).sum::<u64>(), "every byte of every file is counted");
        for (name, bytes) in &files {
            assert_eq!(&std::fs::read(out.join(name)).unwrap(), bytes, "{name} is unpacked whole");
        }

        // sized from every member: the whole tar stream, more than the first member's share
        let size = unpacked_size(&tgz).expect("a gzip is sized");
        assert_eq!(size, tar.len() as u64, "the sum of the members is the tar stream");
        assert!(size > cuts[0] as u64, "{size} is more than the first member's {} bytes", cuts[0]);
    }

    #[test]
    fn what_an_archive_unpacks_to_is_read_from_its_gzip_members() {
        let t = tempfile::tempdir().unwrap();
        let tgz = t.path().join("a.tar.gz");
        make_tgz(&tgz, |b| {
            let mut h = tar::Header::new_gnu();
            h.set_size(4096);
            h.set_mode(0o644);
            h.set_cksum();
            b.append_data(&mut h, "big.bin", &[3u8; 4096][..]).unwrap();
        });
        let packed = std::fs::metadata(&tgz).unwrap().len();
        let n = unpacked_size(&tgz).expect("a gzip is counted from its members");
        assert!(n >= packed && n >= 4096, "{n} for a {packed} byte archive holding 4096 bytes");
        // a zip has no size of that kind: the caller guesses
        let zip = t.path().join("a.zip");
        make_zip(&zip, &[("a.bin", &[1u8; 10])]);
        assert_eq!(unpacked_size(&zip), None);
    }

    // ---- disk budget ----

    fn budget_lib(t: &tempfile::TempDir, limit: u64) -> (Budget, PathBuf) {
        let lib = t.path().join("lib");
        std::fs::create_dir_all(&lib).unwrap();
        (Budget::new(&lib, limit), lib)
    }

    #[test]
    fn a_zip_that_does_not_fit_the_budget_is_refused_before_a_file_is_made() {
        let t = tempfile::tempdir().unwrap();
        let z = t.path().join("a.zip");
        make_zip(&z, &[("one.bin", &[1u8; 1000]), ("two.bin", &[2u8; 1000])]);
        let (b, lib) = budget_lib(&t, 1500);
        let out = t.path().join("out");
        let e = extract_zip(&z, &out, &|n| Some(PathBuf::from(n)), "t", &NoProgress, Some(&b)).unwrap_err();
        assert!(e.to_string().contains("Disk budget") && e.to_string().contains("Nothing was written"), "{e}");
        assert!(!out.exists() || std::fs::read_dir(&out).unwrap().next().is_none(), "no file may be created");
        assert_eq!(b.used().unwrap(), 0);
        assert!(lib.exists());

        // only the entries the mapping selects count, and what is written is counted
        let n = extract_zip(&z, &out, &|n| (n == "one.bin").then(|| PathBuf::from(n)), "t", &NoProgress, Some(&b)).unwrap();
        assert_eq!(n, 1000);
        assert_eq!(b.used().unwrap(), 1000);
        // the next archive finds only 500 left
        let e = extract_zip(&z, &t.path().join("out2"), &|n| (n == "two.bin").then(|| PathBuf::from(n)), "t", &NoProgress, Some(&b)).unwrap_err();
        assert!(e.to_string().contains("500 are left"), "{e}");
        assert_eq!(b.used().unwrap(), 1000);
    }

    #[test]
    fn a_tar_gz_that_does_not_fit_the_budget_is_refused_and_one_that_fits_is_counted() {
        let t = tempfile::tempdir().unwrap();
        let tgz = t.path().join("a.tar.gz");
        make_tgz(&tgz, |b| {
            let mut h = tar::Header::new_gnu();
            h.set_size(4000);
            h.set_mode(0o644);
            h.set_cksum();
            b.append_data(&mut h, "big.bin", &[7u8; 4000][..]).unwrap();
        });
        let (small, _) = budget_lib(&t, 1000);
        let out = t.path().join("out");
        let e = extract_tar_gz(&tgz, &out, "t", &NoProgress, Some(&small)).unwrap_err();
        assert!(e.to_string().contains("Disk budget"), "{e}");
        assert!(!out.join("big.bin").exists());
        assert_eq!(small.used().unwrap(), 0);

        let t2 = tempfile::tempdir().unwrap();
        let (big, _) = budget_lib(&t2, 100_000);
        assert_eq!(extract_tar_gz(&tgz, &out, "t", &NoProgress, Some(&big)).unwrap(), 4000);
        assert_eq!(big.used().unwrap(), 4000);
    }

    #[test]
    fn a_failed_unpack_gives_its_counted_bytes_back() {
        let t = tempfile::tempdir().unwrap();
        let z = t.path().join("a.zip");
        make_zip(&z, &[("one.bin", &[1u8; 800]), ("../evil.bin", &[2u8; 100])]);
        let (b, _) = budget_lib(&t, 10_000);
        let e = extract_zip(&z, &t.path().join("out"), &|n| Some(PathBuf::from(n)), "t", &NoProgress, Some(&b)).unwrap_err();
        assert!(matches!(e, Error::Archive { .. }), "{e}");
        assert_eq!(b.used().unwrap(), 0, "the caller deletes the folder, so the bytes are not spent");
    }

    // ---- issue #369: a file in the staging folder that Windows refuses while unpacking ----

    #[cfg(windows)]
    #[repr(C)]
    struct Overlapped {
        internal: usize,
        internal_high: usize,
        offset: u32,
        offset_high: u32,
        h_event: *mut std::ffi::c_void,
    }

    #[cfg(windows)]
    #[link(name = "kernel32")]
    extern "system" {
        fn LockFileEx(hfile: *mut std::ffi::c_void, flags: u32, reserved: u32, low: u32, high: u32, ov: *mut Overlapped) -> i32;
        fn UnlockFileEx(hfile: *mut std::ffi::c_void, reserved: u32, low: u32, high: u32, ov: *mut Overlapped) -> i32;
    }

    #[cfg(windows)]
    fn lock_whole_file(f: &std::fs::File) -> bool {
        use std::os::windows::io::AsRawHandle;
        let mut ov = Overlapped { internal: 0, internal_high: 0, offset: 0, offset_high: 0, h_event: std::ptr::null_mut() };
        unsafe { LockFileEx(f.as_raw_handle() as *mut _, 0x2, 0, u32::MAX, u32::MAX, &mut ov) != 0 }
    }

    #[cfg(windows)]
    fn unlock_whole_file(f: &std::fs::File) -> bool {
        use std::os::windows::io::AsRawHandle;
        let mut ov = Overlapped { internal: 0, internal_high: 0, offset: 0, offset_high: 0, h_event: std::ptr::null_mut() };
        unsafe { UnlockFileEx(f.as_raw_handle() as *mut _, 0, u32::MAX, u32::MAX, &mut ov) != 0 }
    }

    #[cfg(windows)]
    struct LockFirstChunk {
        target: PathBuf,
        release_after: Duration,
        fired: std::sync::atomic::AtomicBool,
        release: std::sync::Mutex<Option<std::thread::JoinHandle<()>>>,
    }

    #[cfg(windows)]
    impl Progress for LockFirstChunk {
        fn event(&self, ev: ProgressEvent) {
            let Some(name) = &ev.message else { return };
            if !name.ends_with("vcruntime140.dll") || self.fired.swap(true, std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            use std::os::windows::fs::OpenOptionsExt;
            let f = std::fs::OpenOptions::new().read(true).write(true).share_mode(7).open(&self.target).unwrap();
            assert!(lock_whole_file(&f), "the test could lock the first chunk's file");
            let wait = self.release_after;
            let h = std::thread::spawn(move || {
                std::thread::sleep(wait);
                let _ = unlock_whole_file(&f);
                drop(f);
            });
            *self.release.lock().unwrap() = Some(h);
        }
    }

    #[cfg(windows)]
    struct CancelAfter {
        cancel: Arc<std::sync::atomic::AtomicBool>,
    }

    #[cfg(windows)]
    impl Progress for CancelAfter {
        fn event(&self, _: ProgressEvent) {}
        fn cancelled(&self) -> bool {
            self.cancel.load(Ordering::SeqCst)
        }
    }

    /// A real handle that refuses writes on the target file for 300 ms is waited out while creating it.
    #[cfg(windows)]
    #[test]
    fn a_short_lived_handle_on_the_extracted_dll_is_waited_for() {
        use std::os::windows::fs::OpenOptionsExt;
        let t = tempfile::tempdir().unwrap();
        let z = t.path().join("strata-control.zip");
        let body = b"new vcruntime bytes";
        make_zip(&z, &[("python/vcruntime140.dll", body)]);
        let out = t.path().join("lib").join("components").join("strata-control-0.1.77.partial");
        let target = out.join("python").join("vcruntime140.dll");
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(&target, b"old").unwrap();
        let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(&target).unwrap();
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(held);
        });
        let t0 = Instant::now();
        let written = extract_zip(&z, &out, &|n| Some(PathBuf::from(n)), "unpack strata-control", &NoProgress, None).unwrap();
        let waited = t0.elapsed();
        releaser.join().unwrap();
        assert!(waited >= Duration::from_millis(200), "the create was not waited for: {waited:?}");
        assert!(waited < Duration::from_secs(4), "the create wait did not end: {waited:?}");
        assert_eq!(written, body.len() as u64);
        assert_eq!(std::fs::read(&target).unwrap(), body);
    }

    /// A real byte-range lock on the DLL during writing is waited out, the entry is rewritten whole, and its bytes are
    /// counted once in the budget.
    #[cfg(windows)]
    #[test]
    fn a_short_lived_lock_while_writing_the_extracted_dll_is_waited_for_and_counted_once() {
        let t = tempfile::tempdir().unwrap();
        let z = t.path().join("strata-control.zip");
        let big: Vec<u8> = (0..(2 << 20)).map(|i| (i % 251) as u8).collect();
        make_zip(&z, &[("python/vcruntime140.dll", &big), ("BUNDLE.json", b"{}")]);
        let out = t.path().join("lib").join("components").join("strata-control-0.1.77.partial");
        let target = out.join("python").join("vcruntime140.dll");
        let (budget, _) = budget_lib(&t, 10_000_000);
        let sink = LockFirstChunk {
            target: target.clone(),
            release_after: Duration::from_millis(300),
            fired: std::sync::atomic::AtomicBool::new(false),
            release: std::sync::Mutex::new(None),
        };
        let t0 = Instant::now();
        let written = extract_zip(&z, &out, &|n| Some(PathBuf::from(n)), "unpack strata-control", &sink, Some(&budget)).unwrap();
        let waited = t0.elapsed();
        if let Some(h) = sink.release.lock().unwrap().take() {
            h.join().unwrap();
        } else {
            panic!("the first chunk hook did not fire");
        }
        assert!(waited >= Duration::from_millis(200), "the write was not waited for: {waited:?}");
        assert!(waited < Duration::from_secs(4), "the write wait did not end: {waited:?}");
        assert_eq!(std::fs::read(&target).unwrap(), big);
        let total = (big.len() + 2) as u64;
        assert_eq!(written, total);
        assert_eq!(budget.used().unwrap(), total, "a retried entry must be charged once, not once per attempt");
    }

    /// A persistent refusal on the exact issue path keeps the OS error and path in its own code, not the permission prompt.
    #[cfg(windows)]
    #[test]
    fn a_persistent_refusal_on_the_extracted_dll_keeps_its_os_error_and_is_not_a_permission_prompt() {
        use plinth_core::msg::HasCode;
        let t = tempfile::tempdir().unwrap();
        let z = t.path().join("strata-control.zip");
        make_zip(&z, &[("python/vcruntime140.dll", b"new vcruntime bytes")]);
        let out = t.path().join("lib").join("components").join("strata-control-0.1.77.partial");
        let target = out.join("python").join("vcruntime140.dll");
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(&target, b"old").unwrap();
        let mut perm = std::fs::metadata(&target).unwrap().permissions();
        perm.set_readonly(true);
        std::fs::set_permissions(&target, perm).unwrap();
        let t0 = Instant::now();
        let err = extract_zip(&z, &out, &|n| Some(PathBuf::from(n)), "unpack strata-control", &NoProgress, None).unwrap_err();
        let waited = t0.elapsed();
        assert!(waited >= Duration::from_secs(4), "the persistent refusal was not waited for: {waited:?}");
        assert!(waited < Duration::from_secs(12), "the persistent refusal wait did not end: {waited:?}");
        let c = err.coded();
        assert_eq!(c.code.as_str(), "engine_install_write_failed", "{c:?}");
        let reported = c.params["path"].as_str().unwrap().replace('\\', "/");
        assert!(reported.ends_with("components/strata-control-0.1.77.partial/python/vcruntime140.dll"), "{reported}");
        assert_eq!(c.params["operation"], "unpack strata-control");
        assert_eq!(c.params["os_error"], "5");
        let detail = c.params["detail"].as_str().unwrap();
        assert!(detail.contains("os error 5") && detail.contains("Another program still has files in it open"), "{detail}");
        let english = c.english();
        assert!(!english.contains("No permission to write here") && !english.contains("folder of your own"), "misleading permission prompt: {english}");
        assert!(c.missing().is_empty(), "{:?}", c.missing());
        assert_eq!(std::fs::read(&target).unwrap(), b"old", "a refused create must not truncate the existing file");
    }

    #[cfg(windows)]
    struct VirtualClock;

    #[cfg(windows)]
    impl VirtualClock {
        fn start(now: Duration) -> Self {
            super::test_clock::set(now);
            Self
        }
    }

    #[cfg(windows)]
    impl Drop for VirtualClock {
        fn drop(&mut self) {
            super::test_clock::clear();
        }
    }

    #[cfg(windows)]
    struct LateLockFirstChunk {
        target: PathBuf,
        release_after: Duration,
        fired: std::sync::atomic::AtomicBool,
        release: std::sync::Mutex<Option<std::thread::JoinHandle<()>>>,
    }

    #[cfg(windows)]
    impl Progress for LateLockFirstChunk {
        fn event(&self, ev: ProgressEvent) {
            let Some(name) = &ev.message else { return };
            if !name.ends_with("vcruntime140.dll") || self.fired.swap(true, std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            // Pretend the entry has been writing successfully for longer than SETTLE before its first refusal.
            super::test_clock::set(Duration::from_secs(6));
            use std::os::windows::fs::OpenOptionsExt;
            let f = std::fs::OpenOptions::new().read(true).write(true).share_mode(7).open(&self.target).unwrap();
            assert!(lock_whole_file(&f), "the test could lock the first chunk's file");
            let wait = self.release_after;
            let h = std::thread::spawn(move || {
                std::thread::sleep(wait);
                let _ = unlock_whole_file(&f);
                drop(f);
            });
            *self.release.lock().unwrap() = Some(h);
        }
    }

    #[cfg(windows)]
    struct PersistentLateLock {
        target: PathBuf,
        fired: std::sync::atomic::AtomicBool,
        held: std::sync::Mutex<Option<std::fs::File>>,
        cancel_at: Duration,
    }

    #[cfg(windows)]
    impl Progress for PersistentLateLock {
        fn event(&self, ev: ProgressEvent) {
            let Some(name) = &ev.message else { return };
            if !name.ends_with("vcruntime140.dll") || self.fired.swap(true, std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            super::test_clock::set(Duration::from_secs(6));
            use std::os::windows::fs::OpenOptionsExt;
            let f = std::fs::OpenOptions::new().read(true).write(true).share_mode(7).open(&self.target).unwrap();
            assert!(lock_whole_file(&f), "the test could lock the first chunk's file");
            *self.held.lock().unwrap() = Some(f);
        }

        fn cancelled(&self) -> bool {
            let now = super::test_clock::current().unwrap_or_default() + Duration::from_millis(500);
            super::test_clock::set(now);
            now > self.cancel_at
        }
    }

    /// A first refusal arriving after the entry has been writing for longer than SETTLE still gets its retry window;
    /// the retried entry is byte-exact and charged once.
    #[cfg(windows)]
    #[test]
    fn a_late_first_lock_after_a_long_write_still_gets_the_retry_window() {
        let _clock = VirtualClock::start(Duration::ZERO);
        let t = tempfile::tempdir().unwrap();
        let z = t.path().join("strata-control.zip");
        let big: Vec<u8> = (0..(2 << 20)).map(|i| (i % 251) as u8).collect();
        make_zip(&z, &[("python/vcruntime140.dll", &big), ("BUNDLE.json", b"{}")]);
        let out = t.path().join("lib").join("components").join("strata-control-0.1.77.partial");
        let target = out.join("python").join("vcruntime140.dll");
        let (budget, _) = budget_lib(&t, 10_000_000);
        let sink = LateLockFirstChunk {
            target: target.clone(),
            release_after: Duration::from_millis(300),
            fired: std::sync::atomic::AtomicBool::new(false),
            release: std::sync::Mutex::new(None),
        };
        let t0 = Instant::now();
        let written = extract_zip(&z, &out, &|n| Some(PathBuf::from(n)), "unpack strata-control", &sink, Some(&budget)).unwrap();
        let waited = t0.elapsed();
        if let Some(h) = sink.release.lock().unwrap().take() {
            h.join().unwrap();
        } else {
            panic!("the late lock hook did not fire");
        }
        assert!(waited >= Duration::from_millis(200), "the late refusal was not waited for: {waited:?}");
        assert!(waited < Duration::from_secs(4), "the late refusal wait did not end: {waited:?}");
        assert_eq!(std::fs::read(&target).unwrap(), big);
        let total = (big.len() + 2) as u64;
        assert_eq!(written, total);
        assert_eq!(budget.used().unwrap(), total, "a retried entry must be charged once, not once per attempt");
    }

    /// The retry budget starts at the first refusal, not when the entry started, and consecutive failures do not reset
    /// it: a late persistent lock times out after one SETTLE window and keeps path, operation and OS error.
    #[cfg(windows)]
    #[test]
    fn a_late_persistent_lock_times_out_after_one_retry_window() {
        use plinth_core::msg::HasCode;
        let _clock = VirtualClock::start(Duration::ZERO);
        let t = tempfile::tempdir().unwrap();
        let z = t.path().join("strata-control.zip");
        let big: Vec<u8> = (0..(2 << 20)).map(|i| (i % 251) as u8).collect();
        make_zip(&z, &[("python/vcruntime140.dll", &big)]);
        let out = t.path().join("lib").join("components").join("strata-control-0.1.77.partial");
        let target = out.join("python").join("vcruntime140.dll");
        let sink = PersistentLateLock {
            target: target.clone(),
            fired: std::sync::atomic::AtomicBool::new(false),
            held: std::sync::Mutex::new(None),
            cancel_at: Duration::from_secs(30),
        };
        let t0 = Instant::now();
        let err = extract_zip(&z, &out, &|n| Some(PathBuf::from(n)), "unpack strata-control", &sink, None).unwrap_err();
        let waited = t0.elapsed();
        let virtual_now = super::test_clock::current().unwrap_or_default();
        drop(sink.held.lock().unwrap().take());
        assert!(sink.fired.load(std::sync::atomic::Ordering::SeqCst), "the late lock hook did not fire");
        assert!(waited < Duration::from_secs(4), "the virtual timeout must not sleep the real settle time: {waited:?}");
        assert!(virtual_now >= Duration::from_secs(11), "the retry budget started before the first refusal: {virtual_now:?}");
        assert!(virtual_now < Duration::from_secs(30), "the retry wait was reset on consecutive failures: {virtual_now:?}");
        let c = err.coded();
        assert_eq!(c.code.as_str(), "engine_install_write_failed", "{c:?}");
        let reported = c.params["path"].as_str().unwrap().replace('\\', "/");
        assert!(reported.ends_with("components/strata-control-0.1.77.partial/python/vcruntime140.dll"), "{reported}");
        assert_eq!(c.params["operation"], "unpack strata-control");
        assert!(matches!(c.params["os_error"].as_str(), Some("5" | "32" | "33")), "{:?}", c.params["os_error"]);
    }

    /// Cancellation stops a pending retry wait promptly instead of spending the rest of the bounded wait.
    #[cfg(windows)]
    #[test]
    fn cancellation_stops_an_unpack_retry_wait_promptly() {
        use std::sync::atomic::AtomicBool;
        let t = tempfile::tempdir().unwrap();
        let z = t.path().join("strata-control.zip");
        make_zip(&z, &[("python/vcruntime140.dll", b"new vcruntime bytes")]);
        let out = t.path().join("lib").join("components").join("strata-control-0.1.77.partial");
        let target = out.join("python").join("vcruntime140.dll");
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(&target, b"old").unwrap();
        let mut perm = std::fs::metadata(&target).unwrap().permissions();
        perm.set_readonly(true);
        std::fs::set_permissions(&target, perm).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let c = cancel.clone();
        let canceller = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            c.store(true, Ordering::SeqCst);
        });
        let t0 = Instant::now();
        let err = extract_zip(&z, &out, &|n| Some(PathBuf::from(n)), "unpack strata-control", &CancelAfter { cancel }, None).unwrap_err();
        let elapsed = t0.elapsed();
        canceller.join().unwrap();
        assert!(matches!(err, Error::Cancelled), "expected cancellation, got {err:?}");
        assert!(elapsed < Duration::from_millis(800), "cancellation waited for the full retry limit: {elapsed:?}");
    }

    struct CancelOnSizing {
        calls: std::sync::atomic::AtomicU64,
    }

    impl Progress for CancelOnSizing {
        fn event(&self, _: ProgressEvent) {}
        fn cancelled(&self) -> bool {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) >= 1
        }
    }

    #[test]
    fn tar_gz_sizing_pass_runs_only_with_budget_and_is_cancellable() {
        let t = tempfile::tempdir().unwrap();
        let tgz = t.path().join("sizing.tar.gz");
        make_tgz(&tgz, |b| {
            let mut h = tar::Header::new_gnu();
            h.set_size(64);
            h.set_mode(0o644);
            h.set_cksum();
            b.append_data(&mut h, "payload.bin", &[7u8; 64][..]).unwrap();
        });

        let before_none = TAR_SIZING_PASSES.load(Ordering::SeqCst);
        let out_none = t.path().join("out-none");
        extract_tar_gz(&tgz, &out_none, "unpack", &NoProgress, None).unwrap();
        assert_eq!(
            TAR_SIZING_PASSES.load(Ordering::SeqCst),
            before_none,
            "budget-less tar extraction must not run a sizing decompression pass"
        );

        let lib_cancel = t.path().join("lib-cancel");
        std::fs::create_dir_all(&lib_cancel).unwrap();
        let budget_cancel = Budget::new(&lib_cancel, 10_000);
        let before_cancel = TAR_SIZING_PASSES.load(Ordering::SeqCst);
        let sink = CancelOnSizing {
            calls: std::sync::atomic::AtomicU64::new(0),
        };
        let out_cancel = t.path().join("out-cancel");
        let err = extract_tar_gz(&tgz, &out_cancel, "unpack", &sink, Some(&budget_cancel)).unwrap_err();
        assert!(matches!(err, Error::Cancelled), "expected cancellation during sizing, got {err:?}");
        assert_eq!(TAR_SIZING_PASSES.load(Ordering::SeqCst), before_cancel + 1);
        assert!(!out_cancel.exists(), "cancellation during sizing must happen before extraction writes files");
        assert_eq!(budget_cancel.used().unwrap(), 0);

        let lib_ok = t.path().join("lib-ok");
        std::fs::create_dir_all(&lib_ok).unwrap();
        let budget_ok = Budget::new(&lib_ok, 10_000);
        let before_ok = TAR_SIZING_PASSES.load(Ordering::SeqCst);
        let out_ok = t.path().join("out-ok");
        extract_tar_gz(&tgz, &out_ok, "unpack", &NoProgress, Some(&budget_ok)).unwrap();
        assert_eq!(TAR_SIZING_PASSES.load(Ordering::SeqCst), before_ok + 1);
        assert_eq!(std::fs::read(out_ok.join("payload.bin")).unwrap(), vec![7u8; 64]);
    }

}
