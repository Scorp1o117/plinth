#![allow(dead_code)]

use std::io;
use std::path::{Path, PathBuf};

use plinth_core::cas::Linker;
use plinth_core::hash::sha256_bytes;
use tempfile::TempDir;

/// A scratch area with a source directory and a store directory on the same volume.
pub struct Scratch {
    pub tmp: TempDir,
}

impl Scratch {
    pub fn new() -> Scratch {
        Scratch { tmp: tempfile::tempdir().unwrap() }
    }
    pub fn src(&self, name: &str) -> PathBuf {
        self.tmp.path().join("src").join(name)
    }
    pub fn store(&self) -> PathBuf {
        self.tmp.path().join("store")
    }
    pub fn engine(&self, name: &str) -> PathBuf {
        self.tmp.path().join("engine").join(name)
    }
    pub fn write_src(&self, name: &str, data: &[u8]) -> PathBuf {
        let p = self.src(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, data).unwrap();
        p
    }
}

pub fn hash_of(data: &[u8]) -> String {
    sha256_bytes(data)
}

/// Deterministic pseudo-random bytes.
pub fn bytes(len: usize, seed: u8) -> Vec<u8> {
    let mut x = seed as u32 | 0x100;
    (0..len)
        .map(|_| {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            (x >> 24) as u8
        })
        .collect()
}

pub fn same_file(a: &Path, b: &Path) -> bool {
    same_file::is_same_file(a, b).unwrap()
}

/// A linker that always fails, the way a hardlink across volumes does.
pub struct CrossVolumeLinker;

impl Linker for CrossVolumeLinker {
    fn hard_link(&self, _: &Path, _: &Path) -> io::Result<()> {
        #[cfg(windows)]
        let code = 17; // ERROR_NOT_SAME_DEVICE
        #[cfg(not(windows))]
        let code = 18; // EXDEV
        Err(io::Error::from_raw_os_error(code))
    }
}

/// A linker that fails for a reason other than the volume (file system without hardlinks).
pub struct UnsupportedLinker;

impl Linker for UnsupportedLinker {
    fn hard_link(&self, _: &Path, _: &Path) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "hardlinks not supported"))
    }
}
