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
    let mut written = 0u64;
    let mut buf = vec![0u8; 1 << 20];
    for i in 0..z.len() {
        let mut f = z.by_index(i).map_err(|e| bad(e.to_string()))?;
        if f.unix_mode().is_some_and(|m| m & 0o170000 == 0o120000) {
            return Err(bad(format!("entry {:?} is a link", f.name())));
        }
        // enclosed_name rejects absolute paths and `..`
        let Some(name) = f.enclosed_name() else {
            return Err(bad(format!("entry {:?} points outside the target folder", f.name())));
        };
        if f.is_dir() {
            continue;
        }
        let name = name.to_string_lossy().replace('\\', "/");
        let Some(rel) = map(&name) else { continue };
        if !safe_relative(&rel) {
            return Err(bad(format!("entry {name:?} maps to an unsafe path {}", rel.display())));
        }
        let out = dest.join(&rel);
        if let Some(p) = out.parent() {
            std::fs::create_dir_all(p).at(p)?;
        }
        let mut o = File::create(&out).at(&out)?;
        loop {
            let n = f.read(&mut buf).at(&out)?;
            if n == 0 {
                break;
            }
            o.write_all(&buf[..n]).at(&out)?;
            written += n as u64;
            if let Some(t) = &tally {
                t.wrote(n as u64)?;
            }
            tick.tick(written, Some(&name))?;
        }
        o.flush().at(&out)?;
    }
    sink.event(ProgressEvent { task: task.to_string(), done_bytes: total, total_bytes: Some(total), message: None });
    Ok(written)
    })();
    if result.is_err() {
        if let Some(t) = &tally {
            t.refund();
        }
    }
    result
}

/// Uncompressed size of a gzip file from its trailer (the size modulo 4 GiB). `None` when the
/// file is too short.
fn gzip_isize(path: &Path) -> Option<u64> {
    use std::io::{Seek, SeekFrom};
    let mut f = File::open(path).ok()?;
    if f.metadata().ok()?.len() < 18 {
        return None;
    }
    f.seek(SeekFrom::End(-4)).ok()?;
    let mut b = [0u8; 4];
    f.read_exact(&mut b).ok()?;
    Some(u32::from_le_bytes(b) as u64)
}

/// What an archive takes on the disk once it is unpacked, from its own bytes: the gzip trailer's
/// ISIZE for a `.tar.gz` (the size modulo 4 GiB, so never less than the compressed size). `None`
/// for anything else (a zip keeps no total of its files where it can be read for nothing): the
/// caller then falls back to a guess of its own.
pub(crate) fn unpacked_size(archive: &Path) -> Option<u64> {
    let mut magic = [0u8; 2];
    File::open(archive).ok()?.read_exact(&mut magic).ok()?;
    if magic != [0x1f, 0x8b] {
        return None;
    }
    let packed = std::fs::metadata(archive).ok()?.len();
    Some(gzip_isize(archive)?.max(packed))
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
/// ask for comes from the gzip trailer (at least the compressed size, for archives of 4 GiB or more
/// where the trailer wraps around). An entry is counted before it is written.
pub fn extract_tar_gz(archive: &Path, dest: &Path, task: &str, sink: &dyn Progress, budget: Option<&Budget>) -> Result<u64> {
    let bad = |reason: String| Error::Archive { archive: archive.to_path_buf(), reason };
    let size = std::fs::metadata(archive).at(archive)?.len();
    let tally: Option<Tally> = match budget {
        Some(b) => Some(b.begin(task, gzip_isize(archive).unwrap_or(0).max(size))?),
        None => None,
    };
    let result = (|| -> Result<u64> {
    let counter = Arc::new(AtomicU64::new(0));
    let file = Counting { inner: File::open(archive).at(archive)?, n: counter.clone() };
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
    let mut tick = Ticker::new(task, size, sink);
    let mut written = 0u64;
    for entry in tar.entries().map_err(|e| bad(e.to_string()))? {
        let mut entry = entry.map_err(|e| bad(e.to_string()))?;
        let kind = entry.header().entry_type();
        let path = entry.path().map_err(|e| bad(e.to_string()))?.into_owned();
        if kind.is_symlink() || kind.is_hard_link() {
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
        let out = dest.join(&path);
        if let Some(p) = out.parent() {
            std::fs::create_dir_all(p).at(p)?;
        }
        if let Some(t) = &tally {
            t.wrote(entry.size())?;
        }
        // the target path, tar's own words, and the OS error underneath them
        entry.unpack(&out).map_err(|e| bad(format!("{}: {}", path.display(), with_sources(&e))))?;
        written += entry.size();
        tick.tick(counter.load(Ordering::Relaxed), Some(&path.to_string_lossy()))?;
    }
    sink.event(ProgressEvent { task: task.to_string(), done_bytes: size, total_bytes: Some(size), message: None });
    Ok(written)
    })();
    if result.is_err() {
        if let Some(t) = &tally {
            t.refund();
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
        assert!(!tar_layer.contains(&os_layer), "tar's own message says nothing about the reason the write failed: {tar_layer}");

        let msg = extract_tar_gz(&tgz, &out, "t", &NoProgress, None).unwrap_err().to_string();
        assert!(msg.contains(&tar_layer), "tar's message is kept: {msg}");
        assert!(msg.contains(&os_layer), "the reason the write failed must be in the message: {msg}");
        assert!(msg.contains("blocked.bin"), "the entry's path is kept: {msg}");
        assert!(msg.starts_with("unpacking ") && msg.contains("failed: "), "the archive is still named: {msg}");
    }

    #[test]
    fn what_an_archive_unpacks_to_is_read_from_its_gzip_trailer() {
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
        let n = unpacked_size(&tgz).expect("a gzip trailer carries the size");
        assert!(n >= packed && n >= 4096, "{n} for a {packed} byte archive holding 4096 bytes");
        // a zip has no trailer of that kind: the caller guesses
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
}