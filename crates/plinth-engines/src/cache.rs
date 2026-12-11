//! What a library keeps that can be deleted: the installer archives an engine install or update left in
//! `downloads/`, and the run folders under `runs/` older than the newest N (issue #201, item 3b).
//!
//! [`scan`] is read-only and lists exactly what [`clean`] deletes. [`clean`] deletes nothing without the caller's
//! confirmation, and never these:
//!
//! * a `.part` or `.part.json` file, or anything under `downloads/quarantine/` — an unfinished download is named by
//!   [`plinth_runtime::library::partial_names`] and is only ever reported, never deleted;
//! * a run folder an instance record says is `running`, `starting` or `stopping` (a gateway that died without writing
//!   `stopped` leaves the folder kept, which is the safe way to be wrong);
//! * the newest `keep` run folders, whatever else is true of them. `keep` is at least 1, so the newest run is never
//!   listed.
//!
//! **The open-handle guard is Windows-only.** [`crate::mtp::open_by_another_program`] refuses a path another program has
//! open, and only Windows can answer that question — the same platform limit [`crate::job::process_alive`] has. There it
//! also keeps a run folder whose `stdout.log`/`stderr.log` an engine still writes to, and an installer archive an install
//! is unpacking (a download itself is written to its `.part` file and only renamed when it is complete and verified, so a
//! listed archive is one nobody is fetching). On Linux and elsewhere that check answers "not open":
//!
//! * a run is protected by the instance record above and by the newest-`keep` rule alone, so a run no record names can be
//!   listed; the newest `--keep` guard still covers the run that started last;
//! * an installer archive an install is using is not recognised either. Its retry fetches a missing archive again, which
//!   is what lets such an install fail once instead of reading a half-written file;
//! * between a download's rename and its first read, a few milliseconds are unguarded on every platform.
//!
//! Nothing here duplicates the desktop's cache page: that one deletes unreferenced store blobs and unfinished derived
//! folders, and this one does not touch `store/` or `derived/` at all.

use std::fmt;
use std::path::{Path, PathBuf};

use serde::Serialize;

use plinth_runtime::library::partial_names;

use crate::instances::InstanceStore;
use crate::library::Library;
use crate::mtp::open_by_another_program;

/// The extensions an installer download lands under: the llama.cpp zips and tarballs and the Strata/PolyStrata/Basalt
/// packages. A complete file with one of these names in `downloads/` is an archive whose install never removed it.
const ARCHIVE_SUFFIXES: [&str; 4] = [".zip", ".tar.gz", ".tgz", ".7z"];

/// The states an instance record writes for a run that is not over yet (`crate::instances::LastRun::state`).
const LIVE_RUN_STATES: [&str; 3] = ["running", "starting", "stopping"];

/// One path a scan lists and a clean deletes: an archive file or a run folder, with the bytes it holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Item {
    pub path: PathBuf,
    pub bytes: u64,
}

/// What [`scan`] lists: the deletable leftovers of one library, and what it deliberately left alone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Plan {
    pub root: PathBuf,
    /// How many of the newest run folders are kept (at least 1).
    pub keep: usize,
    pub archives: Vec<Item>,
    pub runs: Vec<Item>,
    /// Run folders that are older than the newest `keep` but were kept because something says the run is alive.
    pub runs_in_use: usize,
    /// The unfinished downloads (`*.part`), named as a person reads them: never listed, never deleted.
    pub unfinished_downloads: Vec<String>,
}

impl Plan {
    pub fn archive_bytes(&self) -> u64 {
        self.archives.iter().map(|i| i.bytes).sum()
    }

    pub fn run_bytes(&self) -> u64 {
        self.runs.iter().map(|i| i.bytes).sum()
    }

    /// What a clean of this plan frees.
    pub fn bytes(&self) -> u64 {
        self.archive_bytes() + self.run_bytes()
    }

    pub fn is_empty(&self) -> bool {
        self.archives.is_empty() && self.runs.is_empty()
    }
}

/// Why a clean refused to delete anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The caller did not confirm: a cleanup deletes only what a person (or a script) asked for with `--confirm`.
    NeedsConfirm,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::NeedsConfirm => f.write_str("nothing was deleted: a cleanup deletes only what you confirm with --confirm"),
        }
    }
}

impl std::error::Error for Refusal {}

/// What [`clean`] really deleted.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Outcome {
    pub archives_removed: usize,
    pub archive_bytes: u64,
    pub runs_removed: usize,
    pub run_bytes: u64,
    /// The paths that could not be deleted (a file another program opened after the scan, a read-only folder), with the
    /// reason. Everything else was deleted.
    pub failed: Vec<Failure>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Failure {
    pub path: PathBuf,
    pub reason: String,
}

impl Outcome {
    pub fn bytes(&self) -> u64 {
        self.archive_bytes + self.run_bytes
    }
}

/// Lists the leftovers of the library at `root`, read-only: nothing is created, moved or deleted (a file another
/// program has open is opened once more, read-only, to prove it is open).
///
/// `keep` is how many of the newest run folders to keep; 0 means 1, because the newest run is never listed.
pub fn scan(root: &Path, keep: usize) -> Plan {
    let lib = Library::new(root);
    let keep = keep.max(1);
    let downloads = lib.downloads_dir();
    let (runs, runs_in_use) = runs_older_than(&lib, keep);
    Plan {
        root: root.to_path_buf(),
        keep,
        archives: archives(&downloads),
        runs,
        runs_in_use,
        unfinished_downloads: partial_names(&downloads),
    }
}

/// Deletes exactly what [`scan`] lists. Without `confirm` nothing is touched and the answer is
/// [`Refusal::NeedsConfirm`]; a path that cannot be deleted is reported in [`Outcome::failed`] and everything else
/// still goes.
pub fn clean(root: &Path, keep: usize, confirm: bool) -> Result<Outcome, Refusal> {
    if !confirm {
        return Err(Refusal::NeedsConfirm);
    }
    let plan = scan(root, keep);
    let mut out = Outcome::default();
    for a in &plan.archives {
        match std::fs::remove_file(&a.path) {
            Ok(()) => {
                out.archives_removed += 1;
                out.archive_bytes += a.bytes;
            }
            Err(e) => out.failed.push(Failure { path: a.path.clone(), reason: e.to_string() }),
        }
    }
    for r in &plan.runs {
        match std::fs::remove_dir_all(&r.path) {
            Ok(()) => {
                out.runs_removed += 1;
                out.run_bytes += r.bytes;
            }
            Err(e) => out.failed.push(Failure { path: r.path.clone(), reason: e.to_string() }),
        }
    }
    Ok(out)
}

/// The complete installer archives directly in `downloads/`. A `.part` file is an unfinished download and is never one
/// of them; `quarantine/` holds a file a checksum refused and is left as it is.
fn archives(downloads: &Path) -> Vec<Item> {
    let Ok(rd) = std::fs::read_dir(downloads) else { return Vec::new() };
    let mut out: Vec<Item> = rd
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter(|e| is_installer_archive(&e.file_name().to_string_lossy()))
        .filter(|e| !open_by_another_program(&e.path()))
        .filter_map(|e| {
            let path = e.path();
            let bytes = e.metadata().ok()?.len();
            Some(Item { path, bytes })
        })
        .collect();
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

fn is_installer_archive(name: &str) -> bool {
    if name.ends_with(".part") || name.ends_with(".part.json") {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    ARCHIVE_SUFFIXES.iter().any(|s| lower.ends_with(s))
}

/// The run folders older than the newest `keep`, minus the ones something says are alive, and how many were kept for
/// that reason. `run_dirs` is sorted by name, and a run folder's name starts with its `yyyymmdd-hhmmss` stamp, so the
/// sort is the order the runs started in.
fn runs_older_than(lib: &Library, keep: usize) -> (Vec<Item>, usize) {
    let mut dirs = run_dirs(&lib.runs_dir());
    let keep_from = dirs.len().saturating_sub(keep);
    dirs.truncate(keep_from);
    let live = runs_reported_running(lib);
    let (mut out, mut in_use) = (Vec::new(), 0usize);
    for (_, path) in dirs {
        if live.iter().any(|l| l == &path) || run_logs_open(&path) {
            in_use += 1;
            continue;
        }
        out.push(Item { bytes: tree_bytes(&path), path });
    }
    (out, in_use)
}

/// Every folder under `runs/` whose name starts with a run stamp, oldest first. Anything else in that folder (a file, a
/// folder of another shape) is not a run of Plinth's and is never listed.
fn run_dirs(runs: &Path) -> Vec<(String, PathBuf)> {
    let Ok(rd) = std::fs::read_dir(runs) else { return Vec::new() };
    let mut out: Vec<(String, PathBuf)> = rd
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let path = e.path();
            if run_stamp(&name).is_some() {
                Some((name, path))
            } else {
                None
            }
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// The `yyyymmdd-hhmmss` stamp a run folder's name starts with (`20261206-173045-llama_cpp`), or `None` when the name
/// is not one of [`Library::new_run_dir`]'s.
fn run_stamp(name: &str) -> Option<&str> {
    let b = name.as_bytes();
    let digits = |r: std::ops::Range<usize>| b[r].iter().all(u8::is_ascii_digit);
    (b.len() >= 15 && digits(0..8) && b[8] == b'-' && digits(9..15)).then(|| &name[..15])
}

/// The run folders an instance record says are running, starting or stopping: the gateway writes `running` when it
/// publishes a start and `stopped` when the run ends, so a record left at `running` by a crash keeps that folder too.
fn runs_reported_running(lib: &Library) -> Vec<PathBuf> {
    InstanceStore::new(lib)
        .list()
        .instances
        .into_iter()
        .filter_map(|i| i.last_run)
        .filter(|r| LIVE_RUN_STATES.iter().any(|s| r.state.eq_ignore_ascii_case(s)))
        .map(|r| lib.root().join(r.run_dir.trim_start_matches(['/', '\\'])))
        .collect()
}

/// Whether the engine (or the gateway) of this run still holds a log open. On a platform that cannot tell, the answer
/// is `false` and the instance records above are the check.
fn run_logs_open(dir: &Path) -> bool {
    ["stdout.log", "stderr.log"].iter().any(|n| open_by_another_program(&dir.join(n)))
}

/// The bytes a folder holds, all the way down.
fn tree_bytes(path: &Path) -> u64 {
    let Ok(md) = std::fs::symlink_metadata(path) else { return 0 };
    if md.is_file() {
        return md.len();
    }
    let Ok(rd) = std::fs::read_dir(path) else { return 0 };
    rd.flatten().map(|e| tree_bytes(&e.path())).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    use std::io::Write;

    fn write(p: &Path, bytes: &[u8]) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, bytes).unwrap();
    }

    /// A library with a downloads folder, an engines folder and `runs` of the given names, each holding a small log.
    fn library(name: &str, runs: &[&str]) -> (tempfile::TempDir, PathBuf) {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join(name);
        for d in ["downloads", "engines", "runs", "instances"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        for r in runs {
            write(&root.join("runs").join(r).join("stdout.log"), b"ready\n");
        }
        (t, root)
    }

    fn names(items: &[Item]) -> Vec<String> {
        items.iter().map(|i| i.path.file_name().unwrap().to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn scan_lists_complete_archives_and_never_a_partial_one() {
        let (_t, root) = library("scan-archives", &[]);
        let d = root.join("downloads");
        write(&d.join("llama-b12971-bin-win-cuda-13.1-x64.zip"), b"zip");
        write(&d.join("strata-engine-0.1.77-linux.tar.gz"), b"tgz");
        // an unfinished download and its state file, and the file a checksum refused
        write(&d.join("0123456789abcdef-llama-b12971-bin-win-cpu-x64.zip.part"), b"part");
        write(&d.join("0123456789abcdef-llama-b12971-bin-win-cpu-x64.zip.part.json"), b"{}");
        write(&d.join("quarantine").join("bad.zip.1700000000.bad"), b"bad");
        // a leftover that is not an installer archive: the MTP and Basalt patches, which their own steps delete
        write(&d.join("mtp-0123456789abcdef.bin"), b"patch");
        let plan = scan(&root, 20);
        assert_eq!(
            names(&plan.archives),
            vec!["llama-b12971-bin-win-cuda-13.1-x64.zip".to_string(), "strata-engine-0.1.77-linux.tar.gz".to_string()]
        );
        assert_eq!(plan.archive_bytes(), 6);
        assert_eq!(plan.unfinished_downloads, vec!["llama-b12971-bin-win-cpu-x64.zip".to_string()], "an unfinished download is named, never listed");
        assert!(plan.runs.is_empty(), "no run folder is listed: {:?}", plan.runs);
    }

    #[test]
    fn scan_does_not_delete_anything() {
        let (_t, root) = library("scan-read-only", &["20260101-000000-llama_cpp", "20260102-000000-llama_cpp", "20260103-000000-llama_cpp"]);
        let archive = root.join("downloads").join("llama-b12971-bin-win-cpu-x64.zip");
        write(&archive, b"zip");
        let plan = scan(&root, 1);
        assert_eq!(plan.archives.len() + plan.runs.len(), 3, "{plan:?}");
        assert!(archive.is_file(), "a scan deletes nothing");
        assert_eq!(std::fs::read_dir(root.join("runs")).unwrap().count(), 3, "a scan deletes no run folder");
    }

    #[test]
    fn clean_without_confirm_refuses_and_deletes_nothing() {
        let (_t, root) = library("clean-refuses", &["20260101-000000-llama_cpp", "20260102-000000-llama_cpp"]);
        let archive = root.join("downloads").join("llama-b12971-bin-win-cpu-x64.zip");
        write(&archive, b"zip");
        assert_eq!(clean(&root, 1, false), Err(Refusal::NeedsConfirm));
        assert!(archive.is_file());
        assert_eq!(std::fs::read_dir(root.join("runs")).unwrap().count(), 2);
    }

    #[test]
    fn clean_deletes_exactly_what_scan_lists() {
        let (_t, root) = library("clean-lists", &["20260101-000000-llama_cpp", "20260102-000000-llama_cpp", "20260103-000000-llama_cpp"]);
        let archive = root.join("downloads").join("llama-b12971-bin-win-cpu-x64.zip");
        write(&archive, b"zip");
        let plan = scan(&root, 2);
        let out = clean(&root, 2, true).unwrap();
        assert_eq!((out.archives_removed, out.runs_removed), (plan.archives.len(), plan.runs.len()), "{out:?}");
        assert_eq!((out.archive_bytes, out.run_bytes), (plan.archive_bytes(), plan.run_bytes()));
        assert!(out.failed.is_empty() && out.bytes() == plan.bytes(), "{out:?}");
        assert!(!archive.exists());
        assert_eq!(std::fs::read_dir(root.join("runs")).unwrap().count(), 2, "the newest two are kept");
        // a second cleanup has nothing left
        assert!(scan(&root, 2).is_empty());
    }

    #[test]
    fn the_newest_runs_are_never_listed_and_the_keep_count_is_at_least_one() {
        let runs = ["20260101-000000-llama_cpp", "20260102-000000-llama_cpp", "20260103-000000-llama_cpp"];
        let (_t, root) = library("newest-kept", &runs);
        assert_eq!(names(&scan(&root, 2).runs), vec!["20260101-000000-llama_cpp".to_string()]);
        assert!(scan(&root, 3).runs.is_empty());
        // keep 0 is read as 1: the newest run is never listed
        assert_eq!(names(&scan(&root, 0).runs), runs[..2].iter().map(|r| r.to_string()).collect::<Vec<_>>());
        assert_eq!(scan(&root, 0).keep, 1);
    }

    /// A definition whose `last_run` names one run folder, written the way the gateway writes it.
    fn record_run(root: &Path, alias: &str, run_dir: &str, state: &str) {
        use crate::instances::{EngineRef, Instance, LastRun, LaunchParams, ModelRef};
        let mut inst = Instance::new(
            alias,
            None,
            EngineRef::no_build_selected(crate::types::EngineId::LlamaCpp),
            ModelRef { sha256: None, library_id: "local/m/m.gguf".into(), name: "m.gguf".into(), size_bytes: 4, shards: 1 },
            LaunchParams::default(),
        );
        inst.last_run = Some(LastRun { run_dir: run_dir.into(), pid: None, started_at: None, state: state.into() });
        InstanceStore::new(&Library::new(root)).put(&inst).unwrap();
    }

    #[test]
    fn a_run_a_record_says_is_running_is_never_listed() {
        let (_t, root) = library("run-in-use", &["20260101-000000-llama_cpp-default", "20260102-000000-llama_cpp-default", "20260103-000000-llama_cpp"]);
        record_run(&root, "default", "runs/20260101-000000-llama_cpp-default", "running");
        let plan = scan(&root, 1);
        assert_eq!(names(&plan.runs), vec!["20260102-000000-llama_cpp-default".to_string()], "the run a record says is running stays: {:?}", plan.runs);
        assert_eq!(plan.runs_in_use, 1);
        // the record says the run ended: the folder is a leftover like any other
        record_run(&root, "default", "runs/20260101-000000-llama_cpp-default", "stopped");
        assert_eq!(scan(&root, 1).runs.len(), 2);
    }

    /// Windows refuses a read handle that shares nothing while another handle has the file open, which is how a live
    /// run's log and an archive an install is unpacking are recognised. Elsewhere nothing is checked, so the test is
    /// the platform's.
    #[cfg(windows)]
    #[test]
    fn a_file_another_program_has_open_is_never_listed() {
        let (_t, root) = library("open-files", &["20260101-000000-llama_cpp", "20260102-000000-llama_cpp"]);
        let archive = root.join("downloads").join("llama-b12971-bin-win-cpu-x64.zip");
        write(&archive, b"zip");
        let older = root.join("runs").join("20260101-000000-llama_cpp").join("stdout.log");
        let mut held = std::fs::OpenOptions::new().write(true).open(&older).unwrap();
        let held_archive = std::fs::OpenOptions::new().read(true).open(&archive).unwrap();
        let plan = scan(&root, 1);
        assert!(plan.archives.is_empty(), "an archive an install is unpacking is not listed: {:?}", plan.archives);
        assert_eq!(plan.runs_in_use, 1, "a run whose log is still open is not listed: {:?}", plan.runs);
        assert!(plan.runs.is_empty());
        assert!(held.write_all(b"more\n").is_ok() && held_archive.metadata().is_ok(), "the scan only read them");
        drop((held, held_archive));
        assert_eq!(scan(&root, 1).archives.len() + scan(&root, 1).runs.len(), 2, "nothing is open any more");
    }

    #[test]
    fn a_folder_in_runs_that_is_not_a_run_is_never_listed() {
        let (_t, root) = library("odd-entries", &["20260101-000000-llama_cpp", "20260102-000000-llama_cpp"]);
        write(&root.join("runs").join("notes.txt"), b"a person's file");
        std::fs::create_dir_all(root.join("runs").join("a-folder-of-someone-else")).unwrap();
        let plan = scan(&root, 1);
        assert_eq!(names(&plan.runs), vec!["20260101-000000-llama_cpp".to_string()]);
    }
}
