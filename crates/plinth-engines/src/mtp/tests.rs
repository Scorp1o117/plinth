//! Fixture tiers, a small shard and a real `BPDELTA1` patch built in the test: no network and no model of 38 GB.

use super::*;
use crate::adapter::NoProgress;
use std::sync::atomic::{AtomicUsize, Ordering};

fn sha(b: &[u8]) -> String {
    hex::encode(Sha256::digest(b))
}

fn leak(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

/// A syntactically valid `BPDELTA1` patch for `src` -> `payload`, with the named ranges whose bytes come from `payload`, and the
/// header's output hash given (so a test can promise a hash the payload does not rebuild).
fn patch_with(src: &[u8], payload: &[u8], records: &[(u64, u64)], dst_sha: Option<&str>) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(bpd::MAGIC);
    out.extend_from_slice(&Sha256::digest(src));
    let dh = dst_sha.map_or_else(|| sha(payload), str::to_string);
    out.extend_from_slice(&hex::decode(dh).unwrap());
    out.extend_from_slice(&(payload.len() as u64).to_le_bytes());
    out.extend_from_slice(&(records.len() as u64).to_le_bytes());
    for (at, len) in records {
        out.extend_from_slice(&at.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&payload[*at as usize..(*at + *len) as usize]);
    }
    out
}

fn patch_for(src: &[u8], payload: &[u8], records: &[(u64, u64)]) -> Vec<u8> {
    patch_with(src, payload, records, None)
}

const SPANS: [(u64, u64); 3] = [(1000, 4096), (500_000, 8192), (900_000, 1024)];

struct Fx {
    _dir: tempfile::TempDir,
    lib: Library,
    path: PathBuf,
    tiers: &'static [Pinned],
    tier: &'static Pinned,
    src: Vec<u8>,
    dst: Vec<u8>,
    patch: Vec<u8>,
}

fn fx() -> Fx {
    let src: Vec<u8> = (0..1_000_000u32).map(|i| (i % 251) as u8).collect();
    let mut dst = src.clone();
    for (at, len) in SPANS {
        for i in 0..len as usize {
            dst[at as usize + i] = (i as u8).wrapping_mul(31).wrapping_add(7);
        }
    }
    let patch = patch_for(&src, &dst, &SPANS);
    let dir = tempfile::tempdir().unwrap();
    let lib = Library::new(dir.path().join("lib"));
    let path = lib.root().join("models/SC117/demo/main/demo-00001-of-00001.gguf");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, &src).unwrap();
    let tier: &'static Pinned = Box::leak(Box::new(Pinned {
        tier: "UD-Q4_K_XL",
        repo: "SC117/demo",
        revision: "abc123",
        file: "demo-00001-of-00001.gguf",
        size: src.len() as u64,
        old_sha256: leak(sha(&src)),
        new_sha256: leak(sha(&dst)),
        patch_path: "mtp_patch/UD-Q4_K_XL-mtp-20261207.bin",
        patch_size: patch.len() as u64,
        patch_sha256: leak(sha(&patch)),
    }));
    let tiers: &'static [Pinned] = Box::leak(Box::new([*tier]));
    Fx { _dir: dir, lib, path, tiers, tier, src, dst, patch }
}

/// A downloader that writes the fixture patch where `upgrade` expects it, charging it to the ledger like the real one.
struct FakeDownloader {
    body: Vec<u8>,
    budget: Option<Budget>,
}

impl Downloader for FakeDownloader {
    fn download(&self, req: &DownloadRequest, _: &dyn Progress) -> crate::error::Result<()> {
        if let Some(b) = &self.budget {
            let t = b.begin("download the MTP patch", self.body.len() as u64).unwrap();
            t.wrote(self.body.len() as u64).unwrap();
            t.charge_path(&req.dest, self.body.len() as u64).unwrap();
        }
        std::fs::create_dir_all(req.dest.parent().unwrap()).unwrap();
        std::fs::write(&req.dest, &self.body).unwrap();
        Ok(())
    }
}

fn record(f: &Fx, digest: &str) {
    model_digest::record(&f.lib, &f.path, digest, model_digest::Origin::Local).unwrap();
}

#[test]
fn a_tier_matches_by_file_name_and_size() {
    let f = fx();
    assert!(matching_in(f.tiers, "demo-00001-of-00001.gguf", f.tier.size).is_some());
    assert!(matching_in(f.tiers, "DEMO-00001-OF-00001.GGUF", f.tier.size).is_some(), "names are compared without case");
    assert!(matching_in(f.tiers, "demo-00001-of-00001.gguf", f.tier.size + 1).is_none(), "another size is another file");
    assert!(matching_in(f.tiers, "other-00001-of-00001.gguf", f.tier.size).is_none());
    assert!(matching_in(&[], "demo-00001-of-00001.gguf", f.tier.size).is_none(), "the shipped table is empty");
}

#[test]
fn the_recorded_digest_decides_between_old_new_and_not_ours() {
    let f = fx();
    assert_eq!(check_in(f.tiers, &f.lib, &f.path).unwrap().state, State::Unknown, "no record yet");
    record(&f, f.tier.old_sha256);
    assert_eq!(check_in(f.tiers, &f.lib, &f.path).unwrap().state, State::Old);
    record(&f, f.tier.new_sha256);
    assert_eq!(check_in(f.tiers, &f.lib, &f.path).unwrap().state, State::UpToDate);
    record(&f, &"0".repeat(64));
    assert_eq!(check_in(f.tiers, &f.lib, &f.path).unwrap().state, State::NotOurs, "a user's own file is never offered a patch");
    // a file that is not a tier's shard 1 by name or size is not a candidate at all
    let other = f.path.with_file_name("something-else.gguf");
    std::fs::write(&other, &f.src).unwrap();
    let c = check_in(f.tiers, &f.lib, &other).unwrap();
    assert_eq!((c.state, c.tier.is_none()), (State::NotOurs, true));
}

#[test]
fn check_hashed_reads_a_candidate_once_and_records_the_digest() {
    let f = fx();
    assert_eq!(check_hashed_in(f.tiers, &f.lib, &f.path, &NoProgress).unwrap().state, State::Old);
    assert_eq!(model_digest::known(&f.lib, &f.path).as_deref(), Some(f.tier.old_sha256));
    // the second call answers from the record (the file is unchanged, so the record still applies)
    assert_eq!(check_hashed_in(f.tiers, &f.lib, &f.path, &NoProgress).unwrap().state, State::Old);
}

#[test]
fn a_safe_upgrade_replaces_the_file_and_gives_the_patch_back() {
    let f = fx();
    let budget = Budget::new(f.lib.root(), 1 << 30);
    let d = FakeDownloader { body: f.patch.clone(), budget: Some(budget.clone()) };
    let out = upgrade_in(f.tiers, &f.lib, &f.path, Mode::Safe, Some(budget.clone()), &d, &NoProgress).unwrap();
    assert_eq!(out.mode, Mode::Safe);
    assert_eq!(std::fs::read(&f.path).unwrap(), f.dst, "the file is the patched shard");
    assert!(!patch_file(&f.lib, f.tier).exists(), "the patch is deleted once it is applied");
    assert!(!temp_path(&f.path).exists() && !bpd::partial_path(&temp_path(&f.path)).exists(), "no temp file is left");
    assert_eq!(budget.used().unwrap(), f.tier.size, "the patch's bytes went back with it; the new copy stays counted");
    assert_eq!(model_digest::known(&f.lib, &f.path).as_deref(), Some(f.tier.new_sha256), "the new digest is recorded");
    assert_eq!(check_in(f.tiers, &f.lib, &f.path).unwrap().state, State::UpToDate, "the notice is gone");
}

#[test]
fn a_wrong_output_leaves_the_original_and_removes_the_temp() {
    let f = fx();
    let mut bad = f.dst.clone();
    bad[1000] ^= 0xff;
    // the header promises the pinned new hash, the payload rebuilds something else
    let patch = patch_with(&f.src, &bad, &SPANS, Some(f.tier.new_sha256));
    let d = FakeDownloader { body: patch, budget: None };
    let e = upgrade_in(f.tiers, &f.lib, &f.path, Mode::Safe, None, &d, &NoProgress).unwrap_err();
    assert!(matches!(e, Error::HashMismatch { .. }), "{e}");
    assert_eq!(std::fs::read(&f.path).unwrap(), f.src, "the original is untouched");
    assert!(!temp_path(&f.path).exists(), "the temp file is removed");
    assert_eq!(model_digest::known(&f.lib, &f.path).as_deref(), Some(f.tier.old_sha256), "the source digest is what is recorded, never the new one");
}

#[test]
fn an_in_place_upgrade_patches_the_file_and_leaves_no_journal() {
    let f = fx();
    let budget = Budget::new(f.lib.root(), 1 << 30);
    let d = FakeDownloader { body: f.patch.clone(), budget: Some(budget.clone()) };
    let out = upgrade_in(f.tiers, &f.lib, &f.path, Mode::InPlace, Some(budget.clone()), &d, &NoProgress).unwrap();
    assert_eq!(out.mode, Mode::InPlace);
    assert_eq!(std::fs::read(&f.path).unwrap(), f.dst);
    assert!(!journal_path(&f.path).exists(), "the journal is deleted once the result is verified");
    assert_eq!(budget.used().unwrap(), 0, "the patch and the journal both went back");
    assert_eq!(model_digest::known(&f.lib, &f.path).as_deref(), Some(f.tier.new_sha256));
}

#[test]
fn recover_restores_the_bytes_of_an_unfinished_in_place_upgrade() {
    let f = fx();
    // the journal of an upgrade that started, then the crash: one range already patched, the rest untouched
    let patch_file = f.lib.downloads_dir().join("fixture.bin");
    std::fs::create_dir_all(patch_file.parent().unwrap()).unwrap();
    std::fs::write(&patch_file, &f.patch).unwrap();
    let header = bpd::read_header(&patch_file).unwrap();
    let records = bpd::read_records(&patch_file, &header).unwrap();
    let journal = journal_path(&f.path);
    write_journal(&f.path, &journal, &header, &records, &NoProgress, None).unwrap();
    // the first payload written in place, then the process dies
    let mut pf = File::open(&patch_file).unwrap();
    pf.seek(SeekFrom::Start(bpd::HEADER_BYTES + bpd::RECORD_BYTES)).unwrap();
    let mut payload = vec![0u8; SPANS[0].1 as usize];
    pf.read_exact(&mut payload).unwrap();
    let mut model = OpenOptions::new().write(true).open(&f.path).unwrap();
    model.seek(SeekFrom::Start(SPANS[0].0)).unwrap();
    model.write_all(&payload).unwrap();
    drop(model);
    assert_ne!(std::fs::read(&f.path).unwrap(), f.src, "the crash left a patched range behind");

    let r = recover(&f.lib, &f.path, &NoProgress).unwrap().expect("a journal was found");
    assert_eq!(r.sha256, f.tier.old_sha256);
    assert_eq!(std::fs::read(&f.path).unwrap(), f.src, "every original byte is back");
    assert!(!journal.exists());
    assert_eq!(model_digest::known(&f.lib, &f.path).as_deref(), Some(f.tier.old_sha256), "the old digest is recorded again");
    assert!(recover(&f.lib, &f.path, &NoProgress).unwrap().is_none(), "nothing is left to recover");
}

#[test]
fn a_cancelled_in_place_upgrade_restores_the_original() {
    struct CancelAfter {
        after: usize,
        seen: AtomicUsize,
    }
    impl Progress for CancelAfter {
        fn event(&self, _: ProgressEvent) {
            self.seen.fetch_add(1, Ordering::SeqCst);
        }
        fn cancelled(&self) -> bool {
            self.seen.load(Ordering::SeqCst) >= self.after
        }
    }
    let f = fx();
    let budget = Budget::new(f.lib.root(), 1 << 30);
    let d = FakeDownloader { body: f.patch.clone(), budget: Some(budget.clone()) };
    let sink = CancelAfter { after: 2, seen: AtomicUsize::new(0) };
    let e = upgrade_in(f.tiers, &f.lib, &f.path, Mode::InPlace, Some(budget.clone()), &d, &sink).unwrap_err();
    assert!(matches!(e, Error::Cancelled), "{e}");
    assert_eq!(std::fs::read(&f.path).unwrap(), f.src, "a cancelled upgrade leaves the old bytes");
    assert!(!journal_path(&f.path).exists(), "and no journal");
    assert_eq!(model_digest::known(&f.lib, &f.path), None);
}

#[cfg(windows)]
#[test]
fn an_upgrade_is_refused_while_another_program_has_the_file_open() {
    use std::os::windows::fs::OpenOptionsExt;
    let f = fx();
    // an indexer or the antivirus can hold a new file for a moment: try a few times
    let mut held = None;
    for _ in 0..40 {
        match OpenOptions::new().read(true).share_mode(0).open(&f.path) {
            Ok(h) => {
                held = Some(h);
                break;
            }
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(25)),
        }
    }
    let held = held.expect("no other program should hold the fixture");
    assert!(in_use(&f.path).is_some());
    let d = FakeDownloader { body: f.patch.clone(), budget: None };
    let e = upgrade_in(f.tiers, &f.lib, &f.path, Mode::Safe, None, &d, &NoProgress).unwrap_err();
    assert!(e.to_string().contains("open by another program"), "{e}");
    drop(held);
    assert!(in_use(&f.path).is_none());
    assert_eq!(std::fs::read(&f.path).unwrap(), f.src, "the file is untouched");
}

#[test]
fn the_plan_offers_in_place_only_when_the_second_copy_does_not_fit() {
    let f = fx();
    record(&f, f.tier.old_sha256);
    let safe = safe_needs(f.tier.size, f.tier.patch_size);
    let in_place = in_place_needs(f.tier.patch_size);
    let p = plan_in(f.tiers, &f.lib, &f.path, false, Some(safe)).unwrap();
    assert_eq!((p.mode, p.needs_bytes), (Mode::Safe, safe));
    let p = plan_in(f.tiers, &f.lib, &f.path, false, Some(safe - 1)).unwrap();
    assert_eq!(p.mode, Mode::InPlace, "the second copy does not fit");
    assert_eq!((p.needs_bytes, p.in_place_available), (in_place, true));
    let p = plan_in(f.tiers, &f.lib, &f.path, true, Some(safe)).unwrap();
    assert_eq!(p.mode, Mode::InPlace, "asked for explicitly");
    let e = plan_in(f.tiers, &f.lib, &f.path, false, Some(in_place - 1)).unwrap_err();
    assert!(e.to_string().contains("Free some space"), "{e}");
    // no record: the plan says how to get one instead of guessing
    let g = fx();
    let e = plan_in(g.tiers, &g.lib, &g.path, false, Some(safe)).unwrap_err();
    assert!(e.to_string().contains("mtp-check --hash"), "{e}");
}

#[test]
fn the_upgrade_refuses_a_file_that_is_not_the_old_shard() {
    let f = fx();
    record(&f, &"1".repeat(64));
    let d = FakeDownloader { body: f.patch.clone(), budget: None };
    let e = upgrade_in(f.tiers, &f.lib, &f.path, Mode::Safe, None, &d, &NoProgress).unwrap_err();
    assert!(e.to_string().contains("neither the old nor the new shard"), "{e}");
    assert_eq!(std::fs::read(&f.path).unwrap(), f.src);
}

#[test]
fn pending_journals_finds_a_journal_below_models() {
    let f = fx();
    assert!(pending_journals(&f.lib).is_empty());
    std::fs::write(journal_path(&f.path), b"not a real journal").unwrap();
    assert_eq!(pending_journals(&f.lib), vec![journal_path(&f.path)]);
    // a file that cannot be restored is reported, and the journal is kept
    let e = recover(&f.lib, &f.path, &NoProgress).unwrap_err();
    assert!(e.to_string().contains("not an MTP journal"), "{e}");
    assert!(journal_path(&f.path).exists());
}
