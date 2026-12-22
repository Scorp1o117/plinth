//! The CUDA architectures a build's kernels were compiled for, and whether this PC's card is one of them.
//!
//! A manually imported CUDA build can be compiled for a card this PC does not have: its kernels load on another SM target, the
//! engine's own start fails with `CUDA error: no kernel image is available for execution on the device`, and until now that was
//! the first the person heard of it. This module reads the targets before a start and says so, as a warning only: the owner's
//! rule is that Plinth may estimate and warn, never refuse (a structural impossibility is the one exception, and this is not one).
//!
//! **Where the answer comes from**, in this order:
//!
//! 1. The build's own metadata: `archs` in `engine-component.json` (Strata's signed folder manifest, `["sm_75", "sm_120",
//!    "compute_120"]`), `BUILD.json` (the packaging script's own record, `[75, 86, 89, 120]` plus `ptx: true`) or
//!    `BUILD-RECEIPT.json`. It names the compiler targets; nothing is inferred from a folder name or a version number.
//! 2. For a llama.cpp build, which carries no such file: the targets nvcc itself wrote into the fatbin of its `ggml-cuda.dll` /
//!    `libggml-cuda.so` (its `-arch` and `-gencode …,code=` record), or a PTX module's `.target` directive. Only the fatbin
//!    sections are read and only words in that context count: a bare `sm_89` elsewhere in a 65 MB library is a coincidence of bytes,
//!    not a compiler target, and a warning built from one would be a false claim about someone's card.
//!
//! A build that states neither is **unknown**, and unknown says nothing: no warning and no figure, because a guess would be a false
//! claim about someone's card. The answer is kept in the build's capability record (`plinth-caps.json`, see [`crate::caps`]) so a
//! start that reads it does not read a 65 MB library again.
//!
//! **What runs where.** A `sm_` target is a cubin: it runs on its own architecture, on a higher minor of the same major (CUDA's
//! binary compatibility within one major version), and on nothing else. A `sm_120a` target is architecture-specific: exactly that
//! card. A `compute_` target is PTX, which the driver compiles for the card at the first load, so it runs on that architecture or a
//! newer one.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use plinth_core::msg::{Code, Coded};
use serde::{Deserialize, Serialize};

use crate::hardware::{GpuVendor, HardwareFacts};
use crate::types::InstalledBuild;

/// The fatbin header magic every CUDA fatbin starts with, little-endian (`0xBA55ED50`).
const FATBIN_MAGIC: [u8; 4] = [0x50, 0xed, 0x55, 0xba];

/// The metadata files a build may state its targets in, most specific first (`engine-component.json` also carries the PTX targets).
const METADATA: [&str; 3] = ["engine-component.json", "BUILD.json", "BUILD-RECEIPT.json"];

/// The CUDA libraries a llama.cpp build keeps its kernels in, beside the executable.
const KERNEL_LIBS: [&str; 3] = ["ggml-cuda.dll", "ggml-cuda.so", "libggml-cuda.so"];

/// One architecture a build's kernels were compiled for: `sm_89` (a cubin) or `compute_120` (PTX).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Arch {
    /// Compute capability major (`8` for `sm_89`, `12` for `sm_120`).
    pub major: u32,
    /// Compute capability minor (`9` for `sm_89`, `0` for `sm_120`).
    pub minor: u32,
    /// `true` for a `compute_` target: PTX the driver compiles for the card at the first load, so a newer card runs it too.
    pub ptx: bool,
    /// `true` for an architecture-specific target (`sm_120a`): it runs on exactly that architecture, not on a later minor.
    pub specific: bool,
}

impl std::fmt::Display for Arch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let n = self.major * 10 + self.minor;
        write!(f, "{}_{n}{}", if self.ptx { "compute" } else { "sm" }, if self.specific { "a" } else { "" })
    }
}

/// What one build's kernels were compiled for, and which file said so.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    pub archs: Vec<Arch>,
    /// The file the answer was read from (`engine-component.json`, `BUILD.json`, `ggml-cuda.dll`), for the sentence.
    pub source: String,
}

impl Target {
    /// The targets as a person reads them ("sm_75, sm_86, sm_89, sm_120").
    pub fn words(&self) -> String {
        self.archs.iter().map(|a| a.to_string()).collect::<Vec<_>>().join(", ")
    }
}

/// Whether the kernels of `archs` can run on a card of compute capability `cc`. An empty list is not a match: the caller asks only
/// when the build named something.
pub fn runs(archs: &[Arch], cc: (u32, u32)) -> bool {
    archs.iter().any(|a| match (a.ptx, a.specific) {
        // PTX: the driver compiles it for this architecture or a newer one
        (true, _) => (a.major, a.minor) <= cc,
        // an architecture-specific cubin: exactly the card it names
        (false, true) => (a.major, a.minor) == cc,
        // a cubin: its own architecture, or a higher minor of the same major (CUDA's binary compatibility)
        (false, false) => a.major == cc.0 && a.minor <= cc.1,
    })
}

/// The targets of `build`: its metadata is small and always read now (a folder put in by hand may change); the fatbin of a CUDA
/// library is 65 MB, so that answer comes from the build's capability record when one holds it, and is read once when it does not.
pub fn target_of(build: &InstalledBuild) -> Option<Target> {
    if let Some(t) = declared_in_metadata(build) {
        return Some(t);
    }
    let mut notes = Vec::new();
    if let Some(now) = crate::caps::record::Now::of(build, &mut notes) {
        if let Some(rec) = crate::caps::record::read_valid(build, &now, &mut notes) {
            if let Some(t) = rec.cuda {
                return Some(t);
            }
        }
    }
    compiled_in_library(build)
}

/// Reads the targets from the build's files: its metadata first, then the fatbin of a llama.cpp build. No program runs and nothing
/// is written. `None` when the build states nothing.
pub fn from_files(build: &InstalledBuild) -> Option<Target> {
    declared_in_metadata(build).or_else(|| compiled_in_library(build))
}

/// The warning a start of `build` deserves on `hw`, or `None` when the card can run the build, when either side is unknown, or when
/// this is not a CUDA build at all. It never refuses anything: the caller puts the sentence among the plan's warnings.
pub fn warning(build: &InstalledBuild, hw: &HardwareFacts) -> Option<Coded> {
    if !build.build.backend.is_cuda() {
        return None;
    }
    let gpu = hw.primary_gpu().filter(|g| g.vendor == GpuVendor::Nvidia)?;
    let cc = gpu.compute_capability?;
    let target = target_of(build)?;
    if runs(&target.archs, cc) {
        return None;
    }
    Some(
        Coded::new(Code::EngineBuildCudaArchMismatch)
            .with("engine", build.build.engine.label())
            .with("version", build.build.version.clone())
            .with("archs", target.words())
            .with("compute_capability", format!("{}.{}", cc.0, cc.1))
            .with("gpu", gpu.name.clone())
            .with("source", target.source),
    )
}

/// `archs` of the build's own metadata, from the first file that states a usable list. Looked at beside the executable
/// (`bin_dir`) and in the build folder (`root`), because the two differ for a multi-part engine (Basalt keeps its receipt at the
/// root and its executable under `src/bin`).
fn declared_in_metadata(build: &InstalledBuild) -> Option<Target> {
    for dir in [&build.bin_dir, &build.root] {
        for name in METADATA {
            let path = dir.join(name);
            let Some(v) = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok()) else { continue };
            let Some(list) = v.get("archs").and_then(|a| a.as_array()) else { continue };
            let archs = unique(list.iter().filter_map(arch_of_value).collect());
            // an `archs` list this reader cannot parse is not an answer (a HIP `gfx` folder, for example)
            if !archs.is_empty() {
                return Some(Target { archs, source: name.to_string() });
            }
        }
    }
    None
}

/// The targets inside a llama.cpp build's own CUDA library, when the library holds a fatbin.
fn compiled_in_library(build: &InstalledBuild) -> Option<Target> {
    for dir in [&build.bin_dir, &build.root] {
        for name in KERNEL_LIBS {
            let path: PathBuf = dir.join(name);
            if !path.is_file() {
                continue;
            }
            if let Some(archs) = fatbin_archs(&path) {
                return Some(Target { archs, source: name.to_string() });
            }
        }
    }
    None
}

/// The compiler targets of `path` when it is a CUDA library carrying a fatbin: read from the fatbin sections only, and remembered
/// once per process and file (the "may this start now?" question is asked often). Nothing is written: a start that keeps a
/// capability record stores the answer there.
fn fatbin_archs(path: &Path) -> Option<Vec<Arch>> {
    let Ok(meta) = std::fs::metadata(path) else { return None };
    let key = (meta.len(), crate::caps::record::mtime_ns(&meta));
    if let Some((size, mtime, answer)) = seen().lock().ok().and_then(|m| m.get(path).cloned()) {
        if (size, mtime) == key {
            return answer;
        }
    }
    let answer = read_fatbin_archs(path);
    if let Ok(mut m) = seen().lock() {
        m.insert(path.to_path_buf(), (key.0, key.1, answer.clone()));
    }
    answer
}

fn read_fatbin_archs(path: &Path) -> Option<Vec<Arch>> {
    let bytes = std::fs::read(path).ok()?;
    // Only the fatbin sections of the container: a whole-file scan would read `sm_`-prefixed words out of other string tables, and a
    // warning from a word that is not a compiler target is a false claim about someone's card.
    let mut archs: BTreeSet<Arch> = BTreeSet::new();
    let sections = fatbin_sections(&bytes)?;
    for (start, len) in sections {
        let Some(end) = start.checked_add(len) else { continue };
        let Some(body) = bytes.get(start..end) else { continue };
        if !body.windows(FATBIN_MAGIC.len()).any(|w| w == FATBIN_MAGIC) {
            continue;
        }
        archs.extend(archs_in(body));
        if archs.len() >= 64 {
            break;
        }
    }
    (!archs.is_empty()).then(|| archs.into_iter().collect())
}

/// The `(offset, length)` of every fatbin section of a PE (Windows) or ELF (Linux) file, whose name is `.nv_fatb` or `.nv_fatbin`.
/// `None` for any other file or an unreadable header: a CUDA library Plinth cannot parse states nothing.
fn fatbin_sections(bytes: &[u8]) -> Option<Vec<(usize, usize)>> {
    if bytes.starts_with(b"MZ") {
        pe_sections(bytes)
    } else if bytes.starts_with(b"\x7fELF") {
        elf_sections(bytes)
    } else {
        None
    }
}

/// The `.nv_fatb*` sections of a PE image: the COFF section table after the optional header. Every offset is checked against the
/// file, so a truncated or odd header gives no sections instead of a panic.
fn pe_sections(bytes: &[u8]) -> Option<Vec<(usize, usize)>> {
    let pe = u32::from_le_bytes(bytes.get(0x3c..0x40)?.try_into().ok()?) as usize;
    let coff = pe.checked_add(4)?;
    // COFF header: number of sections at +2, size of the optional header at +16, both after the 4-byte PE signature
    let number = u16::from_le_bytes(bytes.get(coff + 2..coff + 4)?.try_into().ok()?) as usize;
    let optional = u16::from_le_bytes(bytes.get(coff + 16..coff + 18)?.try_into().ok()?) as usize;
    let table = coff.checked_add(20)?.checked_add(optional)?;
    let mut out = Vec::new();
    for i in 0..number.min(96) {
        let entry = table.checked_add(i.checked_mul(40)?)?;
        let name = bytes.get(entry..entry.checked_add(8)?)?;
        let name = &name[..name.iter().position(|b| *b == 0).unwrap_or(name.len())];
        if !name.starts_with(b".nv_fatb") {
            continue;
        }
        let size = u32::from_le_bytes(bytes.get(entry + 16..entry + 20)?.try_into().ok()?) as usize;
        let start = u32::from_le_bytes(bytes.get(entry + 20..entry + 24)?.try_into().ok()?) as usize;
        out.push((start, size));
    }
    Some(out)
}

/// The `.nv_fatb*` sections of an ELF image, by its section-name table. Only the little-endian 64-bit and 32-bit layouts the
/// platforms Plinth builds for use are read.
fn elf_sections(bytes: &[u8]) -> Option<Vec<(usize, usize)>> {
    let wide = *bytes.get(4)? == 2;
    if *bytes.get(5)? != 1 {
        return None; // big-endian: not a platform Plinth builds for
    }
    let (shoff, shentsize, shnum, shstrndx) = if wide {
        (
            u64::from_le_bytes(bytes.get(0x28..0x30)?.try_into().ok()?),
            u16::from_le_bytes(bytes.get(0x3a..0x3c)?.try_into().ok()?),
            u16::from_le_bytes(bytes.get(0x3c..0x3e)?.try_into().ok()?),
            u16::from_le_bytes(bytes.get(0x3e..0x40)?.try_into().ok()?),
        )
    } else {
        (
            u64::from(u32::from_le_bytes(bytes.get(0x20..0x24)?.try_into().ok()?)),
            u16::from_le_bytes(bytes.get(0x2e..0x30)?.try_into().ok()?),
            u16::from_le_bytes(bytes.get(0x30..0x32)?.try_into().ok()?),
            u16::from_le_bytes(bytes.get(0x32..0x34)?.try_into().ok()?),
        )
    };
    // (name, offset, size) of one section header
    let header = |i: u64| -> Option<(u64, u64, u64)> {
        let at = usize::try_from(shoff.checked_add(i.checked_mul(u64::from(shentsize))?)?).ok()?;
        let name = u64::from(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
        if wide {
            Some((
                name,
                u64::from_le_bytes(bytes.get(at + 24..at + 32)?.try_into().ok()?),
                u64::from_le_bytes(bytes.get(at + 32..at + 40)?.try_into().ok()?),
            ))
        } else {
            Some((
                name,
                u64::from(u32::from_le_bytes(bytes.get(at + 16..at + 20)?.try_into().ok()?)),
                u64::from(u32::from_le_bytes(bytes.get(at + 20..at + 24)?.try_into().ok()?)),
            ))
        }
    };
    let (_, names_at, names_len) = header(u64::from(shstrndx))?;
    let names = bytes.get(usize::try_from(names_at).ok()?..usize::try_from(names_at.checked_add(names_len)?).ok()?)?;
    let mut out = Vec::new();
    for i in 0..u64::from(shnum).min(96) {
        let (name_at, offset, size) = header(i)?;
        let name = names.get(usize::try_from(name_at).ok()?..)?;
        let name = &name[..name.iter().position(|b| *b == 0).unwrap_or(name.len())];
        if name.starts_with(b".nv_fatb") {
            out.push((usize::try_from(offset).ok()?, usize::try_from(size).ok()?));
        }
    }
    Some(out)
}

/// What one process has already read from one CUDA library, keyed by its path, size and modification time.
type Seen = std::collections::HashMap<PathBuf, (u64, u64, Option<Vec<Arch>>)>;

fn seen() -> &'static std::sync::Mutex<Seen> {
    static SEEN: std::sync::OnceLock<std::sync::Mutex<Seen>> = std::sync::OnceLock::new();
    SEEN.get_or_init(Default::default)
}

/// The compiler targets recorded in `bytes`: what nvcc itself wrote into the cubins (its `-arch` and `-gencode … ,code=` record) and
/// what a PTX module states in its own `.target` directive. The context matters: a bare `sm_89` anywhere else in a 65 MB library is a
/// coincidence of bytes (a symbol, a kernel name, a compressed payload), and a warning built from one would be a false claim about
/// someone's card.
fn archs_in(bytes: &[u8]) -> Vec<Arch> {
    let mut out: BTreeSet<Arch> = BTreeSet::new();
    for needle in [b"-arch".as_slice(), b"--gpu-architecture", b",code=", b".target"] {
        let ptx = needle == b".target";
        let mut at = 0usize;
        while let Some(rel) = bytes.get(at..).and_then(|rest| rest.windows(needle.len()).position(|w| w == needle)) {
            let start = at + rel + needle.len();
            // an option that starts with `-` has to begin a word (`-arch` is not read out of `no-arch`); `,code=` and `.target` carry
            // their own delimiter
            if needle.starts_with(b"-") && at + rel > 0 && bytes[at + rel - 1].is_ascii_alphanumeric() {
                at = start + 1;
                continue;
            }
            for word in targets_after(bytes, start) {
                let Some(a) = std::str::from_utf8(word).ok().and_then(arch_of_word) else { continue };
                out.insert(if ptx { Arch { ptx: true, specific: false, ..a } } else { a });
            }
            at = start;
            if out.len() >= 64 {
                return out.into_iter().collect();
            }
        }
    }
    out.into_iter().collect()
}

/// The target words written after a compiler option: `sm_89` after `-arch `, `compute_89`/`sm_89` after `,code=`, and the
/// bracketed list nvcc also writes (`,code=[sm_89,compute_89]`). Nothing else on the line is read.
fn targets_after<'a>(bytes: &'a [u8], mut at: usize) -> Vec<&'a [u8]> {
    let mut out = Vec::new();
    if bytes.get(at) == Some(&b'=') {
        at += 1;
    }
    while bytes.get(at) == Some(&b' ') {
        at += 1;
    }
    let bracketed = bytes.get(at) == Some(&b'[');
    if bracketed {
        at += 1;
    }
    loop {
        while bytes.get(at) == Some(&b' ') {
            at += 1;
        }
        let start = at;
        while bytes.get(at).is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_') {
            at += 1;
        }
        if at > start {
            out.push(&bytes[start..at]);
        }
        if !bracketed || bytes.get(at) != Some(&b',') {
            break;
        }
        at += 1;
    }
    out
}

fn arch_of_value(v: &serde_json::Value) -> Option<Arch> {
    match v {
        serde_json::Value::Number(n) => n.as_u64().and_then(|n| arch_of_number(n as u32)),
        serde_json::Value::String(s) => arch_of_word(s),
        _ => None,
    }
}

/// `sm_120`, `sm_120a`, `compute_89`, or a bare target number (`120`): the forms the metadata files use.
fn arch_of_word(word: &str) -> Option<Arch> {
    let word = word.trim();
    let (ptx, tail) = if let Some(tail) = word.strip_prefix("compute_") {
        (true, tail)
    } else if let Some(tail) = word.strip_prefix("sm_") {
        (false, tail)
    } else {
        return word.parse::<u32>().ok().and_then(arch_of_number);
    };
    let digits: String = tail.chars().take_while(char::is_ascii_digit).collect();
    let rest = tail[digits.len()..].trim();
    if digits.is_empty() || !(rest.is_empty() || rest.eq_ignore_ascii_case("a")) {
        return None;
    }
    let n = digits.parse::<u32>().ok()?;
    arch_of_number(n).map(|a| Arch { ptx, specific: !ptx && !rest.is_empty(), ..a })
}

/// A target written as one number: `75` is sm_75 (7.5) and `120` is sm_120 (12.0). Out of CUDA's range means no answer.
fn arch_of_number(n: u32) -> Option<Arch> {
    (10..300).contains(&n).then(|| Arch { major: n / 10, minor: n % 10, ptx: false, specific: false })
}

/// `archs` without duplicates, in the order the build listed them.
fn unique(archs: Vec<Arch>) -> Vec<Arch> {
    let mut seen = BTreeSet::new();
    archs.into_iter().filter(|a| seen.insert(*a)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Backend, BuildRef, EngineId, InstallMode};
    use serde_json::json;

    fn build(root: &Path, backend: Backend) -> InstalledBuild {
        InstalledBuild {
            build: BuildRef { engine: EngineId::LlamaCpp, version: "b12971".into(), backend },
            root: root.to_path_buf(),
            bin_dir: root.to_path_buf(),
            server_exe: root.join("llama-server.exe"),
            mode: InstallMode::Hardlinked,
            commit: None,
            components: Default::default(),
        }
    }

    fn card(cc: Option<(u32, u32)>) -> HardwareFacts {
        HardwareFacts {
            gpus: vec![crate::hardware::GpuFacts {
                name: "NVIDIA GeForce RTX 4080 SUPER".into(),
                vendor: GpuVendor::Nvidia,
                vram_total_mib: 16_303,
                vram_free_mib: Some(15_000),
                compute_capability: cc,
                driver_version: Some("621.47".into()),
                uuid: None,
            }],
            ram_total_bytes: 32 << 30,
            ram_free_bytes: Some(16 << 30),
        }
    }

    /// A fatbin blob: the magic and the nvcc record a real cubin carries (`-arch sm_89 -m 64`, `-gencode=arch=compute_89,code=sm_89`).
    fn fatbin(nvcc: &str) -> Vec<u8> {
        let mut b = Vec::from(FATBIN_MAGIC);
        b.extend_from_slice(&[0u8; 12]);
        b.extend_from_slice(b"Cuda compilation tools, release 13.4");
        b.push(0);
        b.extend_from_slice(nvcc.as_bytes());
        b.push(0);
        b
    }

    /// A minimal PE image holding the given `(section name, bytes)` sections, each aligned on 0x200. Enough of a COFF header for
    /// [`pe_sections`], which is what a real `ggml-cuda.dll` is read through.
    fn pe(sections: &[(&str, &[u8])]) -> Vec<u8> {
        let mut data: Vec<u8> = Vec::new();
        let mut entries: Vec<u8> = Vec::new();
        let mut at = 0x200usize;
        for (name, body) in sections {
            let mut e = [0u8; 40];
            let n = name.as_bytes();
            e[..n.len().min(8)].copy_from_slice(&n[..n.len().min(8)]);
            e[8..12].copy_from_slice(&(body.len() as u32).to_le_bytes());
            e[16..20].copy_from_slice(&(body.len() as u32).to_le_bytes());
            e[20..24].copy_from_slice(&(at as u32).to_le_bytes());
            entries.extend_from_slice(&e);
            data.resize(at - 0x200, 0);
            data.extend_from_slice(body);
            at = (at + body.len() + 0x1ff) & !0x1ff;
        }
        let mut out = vec![0u8; 0x200 + data.len()];
        out[0..2].copy_from_slice(b"MZ");
        out[0x3c..0x40].copy_from_slice(&(0x80u32).to_le_bytes());
        out[0x80..0x84].copy_from_slice(b"PE\0\0");
        out[0x84..0x86].copy_from_slice(&0x8664u16.to_le_bytes());
        out[0x86..0x88].copy_from_slice(&(sections.len() as u16).to_le_bytes());
        out[0x98..0x98 + entries.len()].copy_from_slice(&entries);
        out[0x200..].copy_from_slice(&data);
        out
    }

    /// A minimal ELF64 shared object holding one `.nv_fatbin` section, which is what a Linux `libggml-cuda.so` is read through.
    fn elf(fatbin_body: &[u8]) -> Vec<u8> {
        let data_at = 0x100usize;
        let names: &[u8] = b" .nv_fatbin .shstrtab ";
        let names_at = (data_at + fatbin_body.len() + 0xf) & !0xf;
        let shoff = (names_at + names.len() + 0xf) & !0xf;
        let mut out = vec![0u8; shoff + 3 * 64];
        out[0..4].copy_from_slice(b"ELF");
        out[4] = 2; // 64-bit
        out[5] = 1; // little-endian
        out[6] = 1; // version
        out[0x28..0x30].copy_from_slice(&(shoff as u64).to_le_bytes());
        out[0x3a..0x3c].copy_from_slice(&64u16.to_le_bytes());
        out[0x3c..0x3e].copy_from_slice(&3u16.to_le_bytes());
        out[0x3e..0x40].copy_from_slice(&2u16.to_le_bytes()); // the name table is section 2
        out[data_at..data_at + fatbin_body.len()].copy_from_slice(fatbin_body);
        out[names_at..names_at + names.len()].copy_from_slice(names);
        let mut header = |i: usize, name: u32, offset: usize, size: usize| {
            let at = shoff + i * 64;
            out[at..at + 4].copy_from_slice(&name.to_le_bytes());
            out[at + 24..at + 32].copy_from_slice(&(offset as u64).to_le_bytes());
            out[at + 32..at + 40].copy_from_slice(&(size as u64).to_le_bytes());
        };
        header(1, 1, data_at, fatbin_body.len());
        header(2, 12, names_at, names.len());
        out
    }

    #[test]
    fn metadata_targets_are_read_from_both_forms_and_in_order() {
        let t = tempfile::tempdir().unwrap();
        std::fs::write(t.path().join("BUILD.json"), json!({ "archs": [75, 86, 89, 120], "ptx": true }).to_string()).unwrap();
        std::fs::write(t.path().join("engine-component.json"), br#"{"archs":["sm_75","sm_120","compute_120"]}"#).unwrap();
        let b = build(t.path(), Backend::Cuda13);
        let target = from_files(&b).expect("the folder states its targets");
        // the folder manifest also carries the PTX target, so it is preferred
        assert_eq!(target.source, "engine-component.json");
        assert_eq!(target.words(), "sm_75, sm_120, compute_120");
    }

    #[test]
    fn a_folder_that_only_has_build_json_is_read_too() {
        let t = tempfile::tempdir().unwrap();
        std::fs::write(t.path().join("BUILD.json"), json!({ "archs": [75, 86, 89, 120] }).to_string()).unwrap();
        let b = build(t.path(), Backend::Cuda13);
        let target = from_files(&b).expect("BUILD.json states the targets");
        assert_eq!(target.source, "BUILD.json");
        assert_eq!(target.words(), "sm_75, sm_86, sm_89, sm_120");
    }

    #[test]
    fn a_linux_library_is_read_through_its_fatbin_section() {
        let t = tempfile::tempdir().unwrap();
        std::fs::write(t.path().join("libggml-cuda.so"), elf(&fatbin("-gencode=arch=compute_86,code=sm_86"))).unwrap();
        let b = build(t.path(), Backend::Cuda13);
        let target = from_files(&b).expect("the fatbin section states its target");
        assert_eq!((target.source.as_str(), target.words().as_str()), ("libggml-cuda.so", "sm_86"));
    }

    #[test]
    fn a_cubin_runs_within_its_own_major_and_nowhere_else() {
        let sm86 = arch_of_word("sm_86").unwrap();
        assert!(runs(&[sm86], (8, 9)), "a higher minor of the same major runs it");
        assert!(!runs(&[sm86], (8, 0)), "a lower minor does not");
        assert!(!runs(&[sm86], (9, 0)), "another major does not");
        assert!(!runs(&[sm86], (12, 0)), "Blackwell does not run Ada kernels");
    }

    #[test]
    fn an_architecture_specific_target_runs_only_on_that_card() {
        let sm120a = arch_of_word("sm_120a").unwrap();
        assert!(sm120a.specific);
        assert!(runs(&[sm120a], (12, 0)));
        assert!(!runs(&[sm120a], (12, 1)));
    }

    #[test]
    fn ptx_compiles_for_a_newer_card_and_never_for_an_older_one() {
        let ptx89 = arch_of_word("compute_89").unwrap();
        assert!(ptx89.ptx);
        assert!(runs(&[ptx89], (8, 9)));
        assert!(runs(&[ptx89], (12, 0)), "the driver JITs its PTX for a newer card");
        assert!(!runs(&[ptx89], (8, 6)), "and not for an older one");
        assert!(!runs(&[arch_of_word("compute_120").unwrap()], (9, 0)));
    }

    #[test]
    fn a_mismatched_build_warns_with_both_values_and_a_matching_one_does_not() {
        let t = tempfile::tempdir().unwrap();
        std::fs::write(t.path().join("BUILD.json"), json!({ "archs": [120] }).to_string()).unwrap();
        let b = build(t.path(), Backend::Cuda13);
        let w = warning(&b, &card(Some((8, 9)))).expect("sm_120 kernels cannot run on an 8.9 card");
        let sentence = w.english();
        assert!(sentence.contains("sm_120"), "the build's target: {sentence}");
        assert!(sentence.contains("8.9"), "the card's compute capability: {sentence}");
        assert!(sentence.contains("RTX 4080 SUPER"), "the card: {sentence}");
        // the same build on the card it was compiled for says nothing
        assert!(warning(&b, &card(Some((12, 0)))).is_none());
    }

    #[test]
    fn a_build_that_states_nothing_says_nothing() {
        let t = tempfile::tempdir().unwrap();
        let b = build(t.path(), Backend::Cuda13);
        assert!(from_files(&b).is_none(), "nothing is not an empty list of targets");
        assert!(warning(&b, &card(Some((8, 9)))).is_none(), "no false claim about a build nobody asked");
    }

    #[test]
    fn a_card_with_an_unknown_compute_capability_says_nothing() {
        let t = tempfile::tempdir().unwrap();
        std::fs::write(t.path().join("BUILD.json"), json!({ "archs": [120] }).to_string()).unwrap();
        let b = build(t.path(), Backend::Cuda13);
        assert!(warning(&b, &card(None)).is_none());
    }

    #[test]
    fn a_non_cuda_build_is_not_asked_about_cuda_kernels() {
        let t = tempfile::tempdir().unwrap();
        std::fs::write(t.path().join("BUILD.json"), json!({ "archs": [120] }).to_string()).unwrap();
        let b = build(t.path(), Backend::Vulkan);
        assert!(warning(&b, &card(Some((8, 9)))).is_none());
    }

    #[test]
    fn the_fatbin_section_of_a_cuda_library_names_its_targets_and_other_strings_do_not() {
        let t = tempfile::tempdir().unwrap();
        let dll = pe(&[(".rdata", b"-arch sm_120 (a compiler record outside the fatbin)"), (".nv_fatb", &fatbin("-arch sm_89 -m 64"))]);
        std::fs::write(t.path().join("ggml-cuda.dll"), dll).unwrap();
        let b = build(t.path(), Backend::Cuda13);
        let target = from_files(&b).expect("the fatbin section states its targets");
        assert_eq!(target.source, "ggml-cuda.dll");
        // only the fatbin section is read: the `sm_120` in another section is not a compiler target
        assert_eq!(target.words(), "sm_89");
        // the same words without a fatbin are not a compiler record either: a library states nothing
        std::fs::write(t.path().join("ggml-cuda.dll"), pe(&[(".rdata", b"-arch sm_120")])).unwrap();
        assert!(from_files(&b).is_none());
    }

    #[test]
    fn the_gencode_record_names_a_ptx_and_a_cubin_target() {
        // nvcc's own per-target record, as a llama.cpp build passes it to CMake
        let words = archs_in(b"-gencode=arch=compute_120a,code=sm_120a -gencode=arch=compute_89,code=[sm_89,compute_89]");
        assert_eq!(
            words.iter().map(|a| (a.to_string(), a.ptx)).collect::<Vec<_>>(),
            [("sm_89".to_string(), false), ("compute_89".to_string(), true), ("sm_120a".to_string(), false)]
        );
    }

    #[test]
    fn a_hip_arch_list_is_not_read_as_cuda() {
        assert!(arch_of_word("gfx1200").is_none());
        assert!(arch_of_word("rdna4").is_none());
        assert_eq!(arch_of_word("120").unwrap().to_string(), "sm_120");
    }

    #[test]
    fn a_mismatched_plan_carries_the_warning_and_is_still_carried_out() {
        use crate::adapter::EngineAdapter;
        let t = tempfile::tempdir().unwrap();
        let lib = crate::library::Library::new(t.path().join("lib"));
        let dir = lib.build_dir(EngineId::LlamaCpp, "b12971-cuda13");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("llama-server.exe"), b"exe").unwrap();
        std::fs::write(dir.join("ggml-cuda.dll"), pe(&[(".nv_fatb", &fatbin("-arch sm_120"))])).unwrap();
        std::fs::write(
            dir.join("engine.json"),
            br#"{"engine":"llama_cpp","version":"b12971","backend":"cuda13","commit":null,"mode":"hardlinked","external_dir":null,"imported_from":null,"created_at":"2026-01-01T00:00:00.000Z"}"#,
        )
        .unwrap();
        let dl: std::sync::Arc<dyn crate::download::Downloader> = std::sync::Arc::new(crate::download::RuntimeDownloader::new(lib.root()).unwrap());
        let a = crate::llama_cpp::LlamaCppAdapter::new(lib, dl);
        let model = crate::types::ModelFiles { name: "m".into(), shards: vec![t.path().join("m.gguf")], total_bytes: 4, facts: Default::default(), companions: vec![] };
        std::fs::write(t.path().join("m.gguf"), b"GGUF").unwrap();
        let plan = a.plan_for_hardware(&model, &crate::types::LaunchOptions::default(), &card(Some((8, 9)))).expect("a warning never refuses the plan");
        assert!(plan.warnings.iter().any(|w| w.contains("sm_120") && w.contains("8.9")), "the plan carries the warning: {:?}", plan.warnings);
        assert_eq!(plan.build.build.backend, Backend::Cuda13);
    }
}
