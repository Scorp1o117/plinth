//! The file list of a zip archive on a server, and single small files out of it, read with HTTP range requests.
//!
//! An update has to know a few things about a release before it downloads hundreds of megabytes: which tool
//! scripts differ from the installed ones (a zip's directory lists the CRC-32 and size of every file), which format version a
//! model-file tool declares, what `BUILD.json` says. The directory sits at the end of the archive, so a few hundred KB are
//! enough. Nothing here trusts what it reads for installing: the archive itself is still checked against its SHA-256 when it
//! is downloaded. The numbers are used only to decide what to tell the user first.

use flate2::read::DeflateDecoder;
use std::io::Read;

use super::github::GithubClient;
use crate::error::{Error, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZipEntry {
    pub name: String,
    pub crc32: u32,
    pub size: u64,
    compressed: u64,
    method: u16,
    local_header: u64,
}

/// How many bytes at the end of the archive are asked for first. A directory of a few thousand entries fits.
const TAIL: u64 = 512 * 1024;
/// A directory larger than this is not read.
const MAX_DIRECTORY: u64 = 8 << 20;
/// A single file larger than this is not read.
const MAX_ENTRY: u64 = 4 << 20;

fn u16le(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}
fn u32le(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// Where the central directory is: `(offset, size)` from the end-of-directory record in `tail`.
fn directory_place(tail: &[u8]) -> Option<(u64, u64)> {
    let i = tail.windows(4).rposition(|w| w == b"PK\x05\x06")?;
    let size = u32le(tail, i + 12)? as u64;
    let off = u32le(tail, i + 16)? as u64;
    if size == 0xffff_ffff || off == 0xffff_ffff {
        return None; // zip64: not read here
    }
    Some((off, size))
}

/// The entries of a central directory held in `cd`.
pub fn parse_directory(cd: &[u8]) -> Option<Vec<ZipEntry>> {
    let mut out = Vec::new();
    let mut p = 0usize;
    while cd.get(p..p + 4) == Some(b"PK\x01\x02") {
        let method = u16le(cd, p + 10)?;
        let crc32 = u32le(cd, p + 16)?;
        let compressed = u32le(cd, p + 20)? as u64;
        let size = u32le(cd, p + 24)? as u64;
        let (nl, el, cl) = (u16le(cd, p + 28)? as usize, u16le(cd, p + 30)? as usize, u16le(cd, p + 32)? as usize);
        let local_header = u32le(cd, p + 42)? as u64;
        let name = String::from_utf8_lossy(cd.get(p + 46..p + 46 + nl)?).into_owned();
        out.push(ZipEntry { name, crc32, size, compressed, method, local_header });
        p += 46 + nl + el + cl;
    }
    (!out.is_empty()).then_some(out)
}

/// CRC-32 of `bytes`, the same value a zip stores.
pub fn crc32(bytes: &[u8]) -> u32 {
    let mut c = flate2::Crc::new();
    c.update(bytes);
    c.sum()
}

impl GithubClient {
    /// The entries of the zip at `official_url`, which is `total` bytes long (from the release's asset list).
    pub fn remote_zip_entries(&self, official_url: &str, total: u64) -> Result<Vec<ZipEntry>> {
        let bad = |why: &str| Error::Download { url: official_url.to_string(), reason: format!("the archive's file list could not be read: {why}") };
        if total < 22 {
            return Err(bad("too small"));
        }
        let tail_len = total.min(TAIL);
        let tail_start = total - tail_len;
        let tail = self.range(official_url, tail_start, total - 1)?;
        let (off, size) = directory_place(&tail).ok_or_else(|| bad("no zip directory at the end"))?;
        if size > MAX_DIRECTORY || off + size > total {
            return Err(bad("the directory is not where it should be"));
        }
        let cd = if off >= tail_start { tail[(off - tail_start) as usize..(off - tail_start + size) as usize].to_vec() } else { self.range(official_url, off, off + size - 1)? };
        parse_directory(&cd).ok_or_else(|| bad("the directory cannot be parsed"))
    }

    /// The content of one small file of the zip (stored or deflated), checked against the CRC-32 the directory lists.
    pub fn remote_zip_read(&self, official_url: &str, e: &ZipEntry) -> Result<Vec<u8>> {
        let bad = |why: &str| Error::Download { url: official_url.to_string(), reason: format!("{} could not be read from the archive: {why}", e.name) };
        if e.size > MAX_ENTRY || e.compressed > MAX_ENTRY {
            return Err(bad("it is too large to read this way"));
        }
        let head = self.range(official_url, e.local_header, e.local_header + 29)?;
        if head.get(..4) != Some(b"PK\x03\x04") {
            return Err(bad("no file header there"));
        }
        let skip = 30 + u16le(&head, 26).ok_or_else(|| bad("short header"))? as u64 + u16le(&head, 28).ok_or_else(|| bad("short header"))? as u64;
        let data = if e.compressed == 0 { Vec::new() } else { self.range(official_url, e.local_header + skip, e.local_header + skip + e.compressed - 1)? };
        let out = match e.method {
            0 => data,
            8 => {
                let mut v = Vec::new();
                DeflateDecoder::new(&data[..]).take(MAX_ENTRY + 1).read_to_end(&mut v).map_err(|x| bad(&x.to_string()))?;
                v
            }
            m => return Err(bad(&format!("compression method {m}"))),
        };
        if out.len() as u64 != e.size || crc32(&out) != e.crc32 {
            return Err(bad("its size or checksum differs from the directory's"));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn zip_of(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut w = zip::ZipWriter::new(&mut buf);
            for (n, c) in files {
                w.start_file(*n, zip::write::SimpleFileOptions::default()).unwrap();
                w.write_all(c).unwrap();
            }
            w.finish().unwrap();
        }
        buf.into_inner()
    }

    #[test]
    fn the_directory_lists_names_sizes_and_crc32_without_the_content() {
        let z = zip_of(&[("a/tools/x.py", b"print(1)\n"), ("b.txt", b"hello")]);
        let (off, size) = directory_place(&z).unwrap();
        let entries = parse_directory(&z[off as usize..(off + size) as usize]).unwrap();
        assert_eq!(entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["a/tools/x.py", "b.txt"]);
        assert_eq!(entries[1].size, 5);
        assert_eq!(entries[1].crc32, crc32(b"hello"));
        assert_eq!(entries[0].crc32, crc32(b"print(1)\n"));
    }

    #[test]
    fn garbage_has_no_directory() {
        assert!(directory_place(b"not a zip at all").is_none());
        assert!(parse_directory(b"PK\x01\x02short").is_none());
        assert!(parse_directory(b"").is_none());
    }
}
