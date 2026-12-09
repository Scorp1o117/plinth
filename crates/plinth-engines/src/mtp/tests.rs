//! Fixture tiers, a small shard and a real `BPDELTA1` patch built in the test: no network and no model of 40.5 GB.

use super::*;
use crate::adapter::NoProgress;
use std::sync::atomic::{AtomicBool, Ordering};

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
    // the lock files belong to the temp library this test is about, never to the owner's real %LOCALAPPDATA%\Plinth\locks: the
    // whole test binary gets one throw-away lock folder (issue #20)
    plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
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
        // the fixture is a one-part split of its own: there is no published shard 2 for it
        shard2: None,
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

fn patch_in_downloads(f: &Fx) -> PathBuf {
    let p = f.lib.downloads_dir().join("fixture.bin");
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, &f.patch).unwrap();
    p
}

/// The journal a real in-place upgrade writes, without running the upgrade: the model is the old shard.
fn write_valid_journal(f: &Fx) -> (PathBuf, Vec<Record>) {
    let p = patch_in_downloads(f);
    let header = bpd::read_header(&p).unwrap();
    let records = bpd::read_records(&p, &header).unwrap();
    let journal = journal_path(&f.path);
    let file = File::open(&f.path).unwrap();
    write_journal(&file, &f.path, &journal, &header, &records, &NoProgress, None).unwrap();
    (p, records)
}

/// Patches one range in place, as a crash in the middle of an upgrade would leave it.
fn patch_one_range(patch: &Path, model: &Path) {
    let mut pf = File::open(patch).unwrap();
    pf.seek(SeekFrom::Start(bpd::HEADER_BYTES + bpd::RECORD_BYTES)).unwrap();
    let mut payload = vec![0u8; SPANS[0].1 as usize];
    pf.read_exact(&mut payload).unwrap();
    let mut m = OpenOptions::new().write(true).open(model).unwrap();
    m.seek(SeekFrom::Start(SPANS[0].0)).unwrap();
    m.write_all(&payload).unwrap();
    m.sync_all().unwrap();
}

/// Cancels when a progress message says `needle`, once, and (optionally) deletes the journal at that moment (a rollback that
/// cannot find its journal).
struct CancelOn {
    needle: &'static str,
    once: AtomicBool,
    remove: Option<PathBuf>,
}

impl CancelOn {
    fn new(needle: &'static str) -> Self {
        Self { needle, once: AtomicBool::new(true), remove: None }
    }
    fn removing(needle: &'static str, path: PathBuf) -> Self {
        Self { needle, once: AtomicBool::new(true), remove: Some(path) }
    }
}

impl Progress for CancelOn {
    fn event(&self, e: ProgressEvent) {
        if e.message.as_deref().is_some_and(|m| m.contains(self.needle)) && self.once.swap(false, Ordering::SeqCst) {
            if let Some(p) = &self.remove {
                let _ = std::fs::remove_file(p);
            }
        }
    }
    fn cancelled(&self) -> bool {
        !self.once.load(Ordering::SeqCst)
    }
}

fn model_files(path: &Path) -> ModelFiles {
    ModelFiles { name: "demo".into(), shards: vec![path.to_path_buf()], total_bytes: 1, facts: crate::gguf::GgufFacts::default(), companions: Vec::new() }
}

fn is_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[test]
fn the_pinned_table_is_well_formed() {
    // filled from Gemini酱's verification on HF (2026-12-08): 9 UD tiers and 2 GSQ-RCO tiers
    assert_eq!(TIERS.len(), 11, "one entry per tier");
    let mut names: Vec<String> = Vec::new();
    let mut patches: Vec<&str> = Vec::new();
    for t in TIERS {
        assert!(is_hex(t.old_sha256) && is_hex(t.new_sha256) && is_hex(t.patch_sha256), "{}: every hash is 64 lower-case hex (old, new, patch)", t.tier);
        assert_ne!(t.old_sha256, t.new_sha256, "{}: the MTP update changes the shard", t.tier);
        assert_eq!(t.revision.len(), 40, "{}: a full commit, never a branch", t.tier);
        assert!(t.revision.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)), "{}: the revision is lower-case hex", t.tier);
        assert!(t.size > 0 && t.patch_size > 0, "{}: both sizes are real", t.tier);
        assert!(t.patch_size < t.size, "{}: the patch is smaller than the shard it upgrades", t.tier);
        assert!(t.patch_path.starts_with("mtp_patch/"), "{}: patches live under mtp_patch/", t.tier);
        assert!(t.file.ends_with("-00001-of-00002.gguf"), "{}: the tier's shard 1 of a two-part split", t.tier);
        if let Some(p2) = t.shard2 {
            assert_eq!(p2.file, t.file.replace("-00001-of-", "-00002-of-"), "{}: shard 2 is the next part of the same file name", t.tier);
            assert!(is_hex(p2.sha256) && p2.size > 0, "{}: shard 2 has a real size and a 64 lower-case hex SHA-256", t.tier);
            assert!(p2.sha256 != t.old_sha256 && p2.sha256 != t.new_sha256, "{}: shard 2 is another file than shard 1", t.tier);
        }
        assert!(t.repo.starts_with("SC117/Qwen4-35B-A3B-abliterated-"), "{}: the pinned repositories", t.tier);
        let name = std::path::Path::new(t.file).file_name().and_then(|n| n.to_str()).unwrap_or(t.file).to_ascii_lowercase();
        assert!(!names.contains(&name), "{}: every tier's shard 1 file name is unique", t.file);
        names.push(name);
        assert!(!patches.contains(&t.patch_path), "{}: every patch path is unique", t.patch_path);
        patches.push(t.patch_path);
    }
    assert!(matching("UD-Q4_K_XL/Qwen4-35B-A3B-abliterated-UD-Q4_K_XL-00001-of-00002.gguf", 24_719_106_144).is_some(), "the table is what `matching` reads");
    assert!(matching("UD-Q4_K_XL/Qwen4-35B-A3B-abliterated-UD-Q4_K_XL-00001-of-00002.gguf", 24_719_106_145).is_none(), "another size is another file");
}

#[test]
fn a_tier_matches_by_file_name_and_size() {
    let f = fx();
    assert!(matching_in(f.tiers, "demo-00001-of-00001.gguf", f.tier.size).is_some());
    assert!(matching_in(f.tiers, "DEMO-00001-OF-00001.GGUF", f.tier.size).is_some(), "names are compared without case");
    assert!(matching_in(f.tiers, "demo-00001-of-00001.gguf", f.tier.size + 1).is_none(), "another size is another file");
    assert!(matching_in(f.tiers, "other-00001-of-00001.gguf", f.tier.size).is_none());
    assert!(matching_in(&[], "demo-00001-of-00001.gguf", f.tier.size).is_none(), "an empty table matches nothing");
}

#[test]
fn every_tier_is_identified_by_its_content_alone() {
    // one table, eleven tiers: the old shard's digest is `Old`, the new shard's is `UpToDate`, and every pinned digest names one tier
    let mut seen: Vec<&str> = Vec::new();
    for t in TIERS {
        for (sha, want) in [(t.old_sha256, State::Old), (t.new_sha256, State::UpToDate)] {
            let (found, state) = by_digest(sha).unwrap_or_else(|| panic!("{}: {sha} is pinned by the table but not identified", t.tier));
            assert_eq!((found.tier, state), (t.tier, want), "{}: the content proves the tier and the version", t.tier);
            assert!(!seen.contains(&sha), "{}: the digest {sha} is pinned by two tiers", t.tier);
            seen.push(sha);
            assert_eq!(t.state_of(sha), Some(want));
        }
        // the name and size are only the prefilter that decides whether a file is looked at
        assert_eq!(matching(t.file, t.size).map(|p| p.tier), Some(t.tier), "{}", t.tier);
        assert!(by_digest(&format!("{:064x}", 0)).is_none(), "a digest no tier pins identifies nothing");
    }
    assert_eq!(seen.len(), 22, "two pinned shards per tier");
}

#[test]
fn the_recorded_digest_decides_between_old_new_and_not_ours() {
    let f = fx();
    // no digest yet: the name and size make it a candidate, never the tier
    let c = check_in(f.tiers, &f.lib, &f.path).unwrap();
    assert_eq!(c.state, State::Unknown, "no record yet");
    assert!(c.tier.is_none(), "a name and a size are no proof");
    assert_eq!(c.candidate.map(|p| p.tier), Some(f.tier.tier), "it is a candidate by name and size");
    record(&f, f.tier.old_sha256);
    let c = check_in(f.tiers, &f.lib, &f.path).unwrap();
    assert_eq!((c.state, c.tier.map(|p| p.tier)), (State::Old, Some(f.tier.tier)), "the old shard's content is proven, so it is the tier");
    record(&f, f.tier.new_sha256);
    let c = check_in(f.tiers, &f.lib, &f.path).unwrap();
    assert_eq!((c.state, c.tier.map(|p| p.tier)), (State::UpToDate, Some(f.tier.tier)));
    record(&f, &"0".repeat(64));
    let c = check_in(f.tiers, &f.lib, &f.path).unwrap();
    assert_eq!(c.state, State::NotOurs, "a user's own file is never offered a patch");
    assert!(c.tier.is_none(), "another content is not that tier, whatever the name and size");
    assert_eq!(c.candidate.map(|p| p.tier), Some(f.tier.tier));
    // a file that is not a tier's shard 1 by name or size is not a candidate at all
    let other = f.path.with_file_name("something-else.gguf");
    std::fs::write(&other, &f.src).unwrap();
    let c = check_in(f.tiers, &f.lib, &other).unwrap();
    assert_eq!((c.state, c.tier.is_none(), c.candidate.is_none()), (State::NotOurs, true, true));
}

#[test]
fn every_ud_tier_pins_its_second_part_and_the_gsq_tiers_do_not() {
    // The owner's check of the two repositories at the pinned revisions (tree API and SHA256SUMS.txt, where lfs.oid is the SHA-256 of the
    // bytes): shard 2 of every UD tier, its size and digest. Six tiers share one 11.52 GB file; Q5, Q6 and Q8 have their own.
    let expected: &[(&str, u64, &str)] = &[
        ("UD-IQ2_XS", 11_520_258_240, "419b93856e79a6f2338160d98d3b6b75042c57786af92c3010405b7b808dc4b4"),
        ("UD-IQ4_XS", 11_520_258_240, "419b93856e79a6f2338160d98d3b6b75042c57786af92c3010405b7b808dc4b4"),
        ("UD-Q2_K_XL", 11_520_258_240, "419b93856e79a6f2338160d98d3b6b75042c57786af92c3010405b7b808dc4b4"),
        ("UD-Q3_K_XL", 11_520_258_240, "419b93856e79a6f2338160d98d3b6b75042c57786af92c3010405b7b808dc4b4"),
        ("UD-Q4_K_M", 11_520_258_240, "419b93856e79a6f2338160d98d3b6b75042c57786af92c3010405b7b808dc4b4"),
        ("UD-Q4_K_XL", 11_520_258_240, "419b93856e79a6f2338160d98d3b6b75042c57786af92c3010405b7b808dc4b4"),
        ("UD-Q5_K_XL", 15_360_344_256, "936673997e4764f046df6db5b59875c26b2b7cd0dfeb4e369458b02bb9c2f25e"),
        ("UD-Q6_K_XL", 21_760_487_616, "537fac733dd303202d4d13e517fd27eb0726b4e6452a45ae6540fa5db067ba0e"),
        ("UD-Q8_K_XL", 21_760_487_616, "537fac733dd303202d4d13e517fd27eb0726b4e6452a45ae6540fa5db067ba0e"),
    ];
    for (label, size, sha) in expected {
        let t = tier(label).unwrap_or_else(|| panic!("{label} is a pinned tier"));
        let p2 = t.shard2.unwrap_or_else(|| panic!("{label} publishes shard 2"));
        assert_eq!((p2.size, p2.sha256), (*size, *sha), "{label}: the published second part");
        assert_eq!(p2.file, t.file.replace("-00001-of-", "-00002-of-"), "{label}: same folder and prefix, the second part number");
    }
    // every UD tier is in that list and no other tier pins a second part; the GSQ repository publishes shard 1 only (its README's sentence
    // about the Unsloth 11.52 GB file is about another repository's file, never verified byte for byte)
    let ud: Vec<&str> = TIERS.iter().filter(|t| t.repo.ends_with("-UD-GGUF")).map(|t| t.tier).collect();
    assert_eq!(ud.len(), 9, "9 tiers of the UD repository");
    for label in &ud {
        assert!(expected.iter().any(|(l, _, _)| l == label), "{label} is missing from the published list");
    }
    for label in ["IQ2_S", "IQ3_XXS"] {
        assert!(tier(label).unwrap().shard2.is_none(), "{label}: the GSQ repository publishes no shard 2");
    }
    assert_eq!(TIERS.iter().filter(|t| t.shard2.is_some()).count(), 9, "shard 2 is pinned for the 9 UD tiers and no others");
}

#[test]
fn a_same_name_and_size_with_another_content_is_an_unknown_file_not_the_tier() {
    let f = fx();
    // the right name and size, bytes that are neither the old nor the new shard (another model's file copied into its place)
    let mut other = f.dst.clone();
    other[0] ^= 0x01;
    std::fs::write(&f.path, &other).unwrap();
    let c = check_hashed_in(f.tiers, &f.lib, &f.path, &NoProgress).unwrap();
    assert_eq!(c.state, State::NotOurs, "the file was read, and its content is neither pinned digest");
    assert!(c.tier.is_none(), "same name and same size must not be reported as the tier");
    assert_eq!(c.candidate.map(|p| p.tier), Some(f.tier.tier), "it stays a candidate by name and size, nothing more");
    assert_eq!(c.digest.as_deref(), Some(sha(&other).as_str()), "the digest is the file's own");
    // a plan or an upgrade says it is an unknown file, names the tier whose name and size it has, and touches nothing
    let e = plan_in(f.tiers, &f.lib, &f.path, false, Some(u64::MAX)).unwrap_err();
    let msg = e.to_string();
    assert!(msg.contains("neither the old nor the new shard") && msg.contains("unknown file"), "{msg}");
    assert!(msg.contains(f.tier.tier), "the tier whose name and size it has is named: {msg}");
    let d = FakeDownloader { body: f.patch.clone(), budget: None };
    let e = upgrade_in(f.tiers, &f.lib, &f.path, Mode::Safe, None, &d, &NoProgress).unwrap_err();
    assert!(e.to_string().contains("unknown file"), "{e}");
    assert!(!patch_file(&f.lib, f.tier).exists(), "no patch was downloaded");
    assert_eq!(std::fs::read(&f.path).unwrap(), other, "the file is untouched");
}

#[test]
fn a_content_proof_is_required_before_a_patch_is_offered() {
    let f = fx();
    // name and size match, but Plinth has no digest: not "old", and the plan says how to get the proof instead of guessing
    assert_eq!(check_in(f.tiers, &f.lib, &f.path).unwrap().state, State::Unknown);
    let e = plan_in(f.tiers, &f.lib, &f.path, false, Some(u64::MAX)).unwrap_err();
    assert!(e.to_string().contains("mtp-check --hash"), "{e}");
    // read once: the content is the old shard, the tier is proven, and the plan applies
    let c = check_hashed_in(f.tiers, &f.lib, &f.path, &NoProgress).unwrap();
    assert_eq!((c.state, c.tier.map(|p| p.tier)), (State::Old, Some(f.tier.tier)));
    assert_eq!(plan_in(f.tiers, &f.lib, &f.path, false, Some(u64::MAX)).unwrap().tier.tier, f.tier.tier);
    // and once the file has the new shard's bytes, the proof says up to date and there is nothing to upgrade
    std::fs::write(&f.path, &f.dst).unwrap();
    let c = check_hashed_in(f.tiers, &f.lib, &f.path, &NoProgress).unwrap();
    assert_eq!((c.state, c.tier.map(|p| p.tier)), (State::UpToDate, Some(f.tier.tier)));
    assert!(plan_in(f.tiers, &f.lib, &f.path, false, Some(u64::MAX)).unwrap_err().to_string().contains("already has the new MTP weights"));
}

#[test]
fn an_unknown_tier_name_is_refused_the_same_way() {
    assert!(tier("UD-Q9_XXL").is_none());
    assert!(tier("").is_none());
    assert!(tier("demo-00001-of-00001.gguf").is_none(), "a file name is not a tier label");
    assert_eq!(tier("ud-q4_k_xl").map(|p| p.tier), Some("UD-Q4_K_XL"), "a pinned label is found without case");
    // a file of no tier's name is refused exactly as before, whatever its content is
    let f = fx();
    let other = f.path.with_file_name("something-else.gguf");
    std::fs::write(&other, &f.src).unwrap();
    let e = plan_in(f.tiers, &f.lib, &other, false, Some(u64::MAX)).unwrap_err();
    assert!(e.to_string().contains("nothing to upgrade"), "{e}");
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
fn a_wrong_output_leaves_the_original_and_removes_the_temp_with_its_charge() {
    let f = fx();
    let mut bad = f.dst.clone();
    bad[1000] ^= 0xff;
    // the header promises the pinned new hash, the payload rebuilds something else
    let patch = patch_with(&f.src, &bad, &SPANS, Some(f.tier.new_sha256));
    let budget = Budget::new(f.lib.root(), 1 << 30);
    let d = FakeDownloader { body: patch.clone(), budget: Some(budget.clone()) };
    let e = upgrade_in(f.tiers, &f.lib, &f.path, Mode::Safe, Some(budget.clone()), &d, &NoProgress).unwrap_err();
    assert!(matches!(e, Error::HashMismatch { .. }), "{e}");
    assert_eq!(std::fs::read(&f.path).unwrap(), f.src, "the original is untouched");
    assert!(!temp_path(&f.path).exists(), "the temp file is removed");
    assert_eq!(budget.used().unwrap(), patch.len() as u64, "the temp file's bytes went back; the kept patch's stay counted");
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
    assert_eq!(hard_links(&f.path), Some(1), "the fixture is its own file");
}

#[test]
fn recover_restores_the_bytes_of_an_unfinished_in_place_upgrade() {
    let f = fx();
    // the journal of an upgrade that started, then the crash: one range already patched, the rest untouched
    let (patch, _) = write_valid_journal(&f);
    patch_one_range(&patch, &f.path);
    assert_ne!(std::fs::read(&f.path).unwrap(), f.src, "the crash left a patched range behind");

    let r = recover_with(f.tiers, &f.lib, &f.path, &NoProgress).unwrap().expect("a journal was found");
    assert_eq!(r.sha256, f.tier.old_sha256);
    assert_eq!(std::fs::read(&f.path).unwrap(), f.src, "every original byte is back");
    assert!(!journal_path(&f.path).exists());
    assert_eq!(model_digest::known(&f.lib, &f.path).as_deref(), Some(f.tier.old_sha256), "the old digest is recorded again");
    assert!(recover_with(f.tiers, &f.lib, &f.path, &NoProgress).unwrap().is_none(), "nothing is left to recover");
}

#[test]
fn a_cancelled_in_place_upgrade_rolls_the_written_ranges_back() {
    let f = fx();
    let budget = Budget::new(f.lib.root(), 1 << 30);
    let d = FakeDownloader { body: f.patch.clone(), budget: Some(budget.clone()) };
    // the cancel arrives once the patch has started writing ranges, so the rollback has something to undo
    let sink = CancelOn::new("Writing the new MTP weights");
    let e = upgrade_in(f.tiers, &f.lib, &f.path, Mode::InPlace, Some(budget.clone()), &d, &sink).unwrap_err();
    assert!(matches!(e, Error::Cancelled), "{e}");
    assert_eq!(std::fs::read(&f.path).unwrap(), f.src, "a cancelled upgrade leaves the old bytes");
    assert!(!journal_path(&f.path).exists(), "and no journal");
    assert_eq!(budget.used().unwrap(), f.tier.patch_size, "the journal's bytes went back; only the kept patch is counted");
    assert_eq!(model_digest::known(&f.lib, &f.path), None);
}

#[test]
fn a_rollback_that_cannot_finish_reports_that_the_file_needs_recovery() {
    let f = fx();
    let d = FakeDownloader { body: f.patch.clone(), budget: None };
    // the cancel deletes the journal, so the rollback cannot read it: the file is half patched and Plinth must say so
    let sink = CancelOn::removing("Writing the new MTP weights", journal_path(&f.path));
    let e = upgrade_in(f.tiers, &f.lib, &f.path, Mode::InPlace, None, &d, &sink).unwrap_err();
    match &e {
        Error::NeedsRecovery { path, journal, reason } => {
            assert_eq!(path, &f.path);
            assert_eq!(journal, &journal_path(&f.path));
            assert!(reason.contains("restoring the original bytes failed"), "{reason}");
        }
        other => panic!("expected NeedsRecovery, got {other}"),
    }
    assert_ne!(std::fs::read(&f.path).unwrap(), f.src, "the file really is half patched, so saying 'untouched' would be a lie");
    assert!(e.to_string().contains("needs recovery"));
}

#[test]
fn a_leftover_unpublished_journal_is_deleted_and_its_charge_given_back() {
    let f = fx();
    let budget = Budget::new(f.lib.root(), 1 << 30);
    // a crash while the journal was written: only the `.tmp` exists (never published, never replayed)
    let tmp = journal_tmp_path(&f.path);
    std::fs::write(&tmp, b"partial journal").unwrap();
    let t = budget.begin("mtp journal", 0).unwrap();
    t.wrote(15).unwrap();
    t.charge_path(&tmp, 15).unwrap();
    t.finish().unwrap();
    assert_eq!(budget.used().unwrap(), 15);
    assert!(recover_with_budget(f.tiers, &f.lib, &f.path, Some(budget.clone()), &NoProgress).unwrap().is_none());
    assert!(!tmp.exists() && !journal_path(&f.path).exists(), "the unpublished journal is deleted");
    assert_eq!(std::fs::read(&f.path).unwrap(), f.src, "the model was never touched");
    assert_eq!(budget.used().unwrap(), 0, "its bytes go back with it");
}

#[test]
fn a_journal_for_another_file_of_the_same_size_is_left_alone() {
    let f = fx();
    let (patch, _) = write_valid_journal(&f);
    patch_one_range(&patch, &f.path);
    // the same path now holds different bytes of the same length (a re-download, a user's copy)
    let other: Vec<u8> = f.src.iter().map(|b| b.wrapping_add(1)).collect();
    std::fs::write(&f.path, &other).unwrap();
    let e = recover_with(f.tiers, &f.lib, &f.path, &NoProgress).unwrap_err();
    assert!(e.to_string().contains("does not restore this file"), "{e}");
    assert_eq!(std::fs::read(&f.path).unwrap(), other, "nothing is written to a file that does not verify first");
    assert!(journal_path(&f.path).exists(), "the journal is kept");
}

#[test]
fn a_truncated_journal_is_left_alone() {
    let f = fx();
    let (patch, _) = write_valid_journal(&f);
    patch_one_range(&patch, &f.path);
    let journal = journal_path(&f.path);
    let len = std::fs::metadata(&journal).unwrap().len();
    let fh = OpenOptions::new().write(true).open(&journal).unwrap();
    fh.set_len(len - 100).unwrap();
    drop(fh);
    let e = recover_with(f.tiers, &f.lib, &f.path, &NoProgress).unwrap_err();
    assert!(e.to_string().contains("truncated"), "{e}");
    assert_ne!(std::fs::read(&f.path).unwrap(), f.src, "the patched range is still there (nothing was replayed)");
    assert!(journal.exists(), "the journal is kept for a person to look at");
}

#[test]
fn with_an_empty_table_an_unknown_journal_is_reported_and_never_replayed() {
    let f = fx();
    let (patch, _) = write_valid_journal(&f);
    patch_one_range(&patch, &f.path);
    let patched = std::fs::read(&f.path).unwrap();
    // a table that does not hold this journal's tier (the fixture tier is only in `f.tiers`): it must not be replayed
    let e = recover_with(&[], &f.lib, &f.path, &NoProgress).unwrap_err();
    assert!(e.to_string().contains("unknown journal"), "{e}");
    assert_eq!(std::fs::read(&f.path).unwrap(), patched, "nothing was written");
    assert!(journal_path(&f.path).exists());
    let e = recover_all_in(&[], &f.lib, &NoProgress).unwrap_err();
    assert!(e.to_string().contains("unknown journal"), "{e}");
    // the shipped table does not name the fixture tier either, so a start-up replay of this journal is refused the same way
    let e = recover(&f.lib, &f.path, &NoProgress).unwrap_err();
    assert!(e.to_string().contains("unknown journal"), "{e}");
}

#[test]
fn a_start_is_refused_while_an_upgrade_runs_or_a_journal_waits() {
    let f = fx();
    let model = model_files(&f.path);
    assert!(start_refusal(&model).is_none());
    let job = begin_job(&f.path).unwrap();
    let why = start_refusal(&model).expect("a start during a job is refused");
    assert!(why.contains("being upgraded"), "{why}");
    drop(job);
    assert!(start_refusal(&model).is_none(), "the job is gone");
    std::fs::write(journal_path(&f.path), b"x").unwrap();
    let why = start_refusal(&model).expect("a start with a waiting journal is refused");
    assert!(why.contains("journal"), "{why}");
    assert!(why.contains("must be restored"), "{why}");
    // another model's file is not affected
    assert!(start_refusal(&model_files(&f.lib.root().join("models/other.gguf"))).is_none());
}

#[test]
fn two_jobs_of_the_same_file_never_overlap() {
    let f = fx();
    let a = begin_job(&f.path).unwrap();
    let e = begin_job(&f.path).unwrap_err();
    assert!(e.to_string().contains("already being upgraded"), "{e}");
    let g = fx();
    let b = begin_job(&g.path).unwrap();
    drop(a);
    assert!(begin_job(&f.path).is_ok(), "after the first job ends the file can be worked on again");
    drop(b);
}

#[test]
fn a_budget_that_runs_out_while_the_journal_is_written_leaves_nothing_behind() {
    let f = fx();
    let budget = Budget::new(f.lib.root(), 1000);
    let p = patch_in_downloads(&f);
    let header = bpd::read_header(&p).unwrap();
    let records = bpd::read_records(&p, &header).unwrap();
    let journal = journal_path(&f.path);
    // the step starts with its claim (as if a big journal fitted), then its own writes cross the limit
    let t = budget.begin("mtp journal", 0).unwrap();
    let file = File::open(&f.path).unwrap();
    let e = write_journal(&file, &f.path, &journal, &header, &records, &NoProgress, Some(&t)).unwrap_err();
    assert!(matches!(e, Error::Budget(_)), "{e}");
    let _ = t.finish();
    // this is what `patch_in_place` does with a failed journal write: delete the unpublished `.tmp` and give its bytes back
    assert!(delete_and_give_back(Some(&budget), &journal_tmp_path(&f.path), "an unfinished MTP journal was deleted"));
    assert!(!journal_tmp_path(&f.path).exists() && !journal.exists(), "no journal, no temp");
    assert_eq!(std::fs::read(&f.path).unwrap(), f.src, "the model was never written to");
    assert_eq!(budget.used().unwrap(), 0, "the ledger equals where it started");
    // every byte of the journal was counted: the header, each range's 16 bytes and its payload
    let planned = journal_bytes(&records);
    assert_eq!(planned, JOURNAL_HEADER + 3 * bpd::RECORD_BYTES + 4096 + 8192 + 1024);
}

#[test]
fn a_sharing_violation_while_the_transaction_opens_the_file_is_reported_as_in_use() {
    // `hold_model` is the transaction's exclusion (not a check before a later open): a file another program keeps closed cannot be
    // opened at all, and the sentence is the same one `in_use` gives.
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let f = fx();
        let held = OpenOptions::new().read(true).share_mode(0).open(&f.path).unwrap();
        assert!(in_use(&f.path).is_some());
        let e = hold_model(&f.path).unwrap_err();
        assert!(e.to_string().contains("open by another program"), "{e}");
        drop(held);
        assert!(hold_model(&f.path).is_ok());
    }
}

#[test]
fn the_plan_refuses_a_shared_file_and_the_safe_route_keeps_its_other_links() {
    let f = fx();
    record(&f, f.tier.old_sha256);
    // a model the downloader materialised from the content store: the model and the store's blob are one file with two names
    let blob = f.lib.root().join("store/ab/abcdef");
    std::fs::create_dir_all(blob.parent().unwrap()).unwrap();
    std::fs::hard_link(&f.path, &blob).unwrap();
    assert_eq!(hard_links(&f.path), Some(2));
    // the plan says why in place cannot be used, and names the safe route
    let e = plan_in(f.tiers, &f.lib, &f.path, true, Some(u64::MAX)).unwrap_err();
    assert!(e.to_string().contains("hard links"), "{e}");
    assert!(e.to_string().contains("safe route"), "{e}");
    let p = plan_in(f.tiers, &f.lib, &f.path, false, Some(u64::MAX)).unwrap();
    assert_eq!((p.mode, p.in_place_available, p.links), (Mode::Safe, false, Some(2)));
    assert!(p.in_place_refused.as_deref().unwrap_or("").contains("hard links"));
    assert_eq!(p.json()["safe_frees_nothing"], true);
    // asking for in place explicitly is refused before the patch is downloaded
    let d = FakeDownloader { body: f.patch.clone(), budget: None };
    let e = upgrade_in(f.tiers, &f.lib, &f.path, Mode::InPlace, None, &d, &NoProgress).unwrap_err();
    assert!(e.to_string().contains("hard links"), "{e}");
    assert!(!patch_file(&f.lib, f.tier).exists(), "nothing was downloaded");
    assert_eq!(std::fs::read(&f.path).unwrap(), f.src);
    // the safe route replaces this path's entry: the blob keeps the old bytes, the model gets the new ones
    let d = FakeDownloader { body: f.patch.clone(), budget: None };
    upgrade_in(f.tiers, &f.lib, &f.path, Mode::Safe, None, &d, &NoProgress).unwrap();
    assert_eq!(std::fs::read(&f.path).unwrap(), f.dst);
    assert_eq!(std::fs::read(&blob).unwrap(), f.src, "the other link still hashes to the old shard");
    assert_eq!(hard_links(&blob), Some(1), "the model is a new file of its own now; the blob is not shared with it");
    assert_eq!(sha(&std::fs::read(&blob).unwrap()), f.tier.old_sha256, "the content store's bytes are unchanged");
}

#[test]
fn a_file_that_is_not_old_or_new_is_never_offered_a_patch() {
    let f = fx();
    record(&f, &"1".repeat(64));
    let d = FakeDownloader { body: f.patch.clone(), budget: None };
    let e = upgrade_in(f.tiers, &f.lib, &f.path, Mode::Safe, None, &d, &NoProgress).unwrap_err();
    assert!(e.to_string().contains("neither the old nor the new shard"), "{e}");
    assert_eq!(std::fs::read(&f.path).unwrap(), f.src);
    assert!(!patch_file(&f.lib, f.tier).exists());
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
    assert_eq!(p.links, Some(1), "the fixture is its own file, so in place is allowed");
    let e = plan_in(f.tiers, &f.lib, &f.path, false, Some(in_place - 1)).unwrap_err();
    assert!(e.to_string().contains("Free some space"), "{e}");
    // no record: the plan says how to get one instead of guessing
    let g = fx();
    let e = plan_in(g.tiers, &g.lib, &g.path, false, Some(safe)).unwrap_err();
    assert!(e.to_string().contains("mtp-check --hash"), "{e}");
}

#[test]
fn pending_journals_finds_a_journal_below_models() {
    let f = fx();
    assert!(pending_journals(&f.lib).is_empty());
    let (patch, _) = write_valid_journal(&f);
    patch_one_range(&patch, &f.path);
    assert_eq!(pending_journals(&f.lib), vec![f.path.clone()], "the model to recover, not the journal file");
    let done = recover_all_in(f.tiers, &f.lib, &NoProgress).expect("the journal is replayed");
    assert_eq!(done.len(), 1);
    assert_eq!(done[0].path, f.path);
    assert_eq!(std::fs::read(&f.path).unwrap(), f.src);
    assert!(pending_journals(&f.lib).is_empty());
    // a journal that is not a journal at all is reported, and kept
    std::fs::write(journal_path(&f.path), b"not a real journal").unwrap();
    let e = recover_with(f.tiers, &f.lib, &f.path, &NoProgress).unwrap_err();
    assert!(e.to_string().contains("shorter than an MTP journal header") || e.to_string().contains("not an MTP journal"), "{e}");
    assert!(journal_path(&f.path).exists());
}

/// A linker that refuses every hardlink, as one across volumes does (`ERROR_NOT_SAME_DEVICE`): the import of a folder the user keeps
/// on another disk references its files in place and links nothing into the store or the model folder.
struct CrossVolume;

impl plinth_core::cas::Linker for CrossVolume {
    fn hard_link(&self, _: &Path, _: &Path) -> std::io::Result<()> {
        #[cfg(windows)]
        let code = 17;
        #[cfg(not(windows))]
        let code = 18;
        Err(std::io::Error::from_raw_os_error(code))
    }
}

/// The fixture tier's old shard imported from a folder the user keeps on another disk: the library's model folder holds only the
/// manifest and the import sidecar, and the 1 MB shard stays in `elsewhere/`, the path the sidecar records.
struct Imported {
    fx: Fx,
    source_dir: PathBuf,
    source: PathBuf,
    model_dir: PathBuf,
}

impl Imported {
    /// The files beside the user's shard, by name and size: what a dry run must leave exactly as it was.
    fn source_entries(&self) -> Vec<(String, u64)> {
        let mut v: Vec<(String, u64)> = std::fs::read_dir(&self.source_dir)
            .unwrap()
            .flatten()
            .map(|e| (e.file_name().to_string_lossy().into_owned(), e.metadata().unwrap().len()))
            .collect();
        v.sort();
        v
    }

    fn model_entries(&self) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(&self.model_dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }
}

/// [`fx`], and its shard imported from a folder outside the library (`bytes` is the content the user's copy has: the same size as the
/// fixture shard, so the import records that content's digest for that file).
fn imported_with(bytes: &[u8]) -> Imported {
    import_into(fx(), bytes)
}

fn import_into(f: Fx, bytes: &[u8]) -> Imported {
    let source_dir = f._dir.path().join("elsewhere").join("Demo-Q4_K_XL");
    std::fs::create_dir_all(&source_dir).unwrap();
    let source = source_dir.join("demo-00001-of-00001.gguf");
    std::fs::write(&source, bytes).unwrap();
    // the library's own copy goes away: the model is only where the user keeps it
    std::fs::remove_file(&f.path).unwrap();

    let lib = plinth_runtime::Library::open(f.lib.root()).unwrap();
    let cas = plinth_core::cas::Cas::open_with_linker(lib.store_dir(), Box::new(CrossVolume)).unwrap();
    let rep = lib.import_folder_with(cas, &source_dir, &plinth_runtime::progress::NullSink).unwrap();
    assert!(
        rep.files.iter().all(|x| x.placement == plinth_runtime::ImportPlacement::ReferencedInPlace),
        "the fake linker refuses every hardlink, so nothing is linked into the model folder: {:?}",
        rep.files
    );
    let source_abs = {
        let c = std::fs::canonicalize(&source).unwrap();
        let s = c.to_string_lossy().into_owned();
        // the library stores paths without the verbatim prefix `canonicalize` adds on Windows
        PathBuf::from(s.strip_prefix(r"\\?\").map(str::to_string).unwrap_or(s))
    };
    Imported { fx: f, source_dir, source: source_abs, model_dir: rep.model_dir }
}

fn imported() -> Imported {
    let f = fx();
    let src = f.src.clone();
    import_into(f, &src)
}

#[test]
fn a_shard_imported_from_another_volume_is_found_where_it_stays_and_offered_the_patch() {
    let i = imported();
    // the model folder under `models/` holds no shard at all: only the manifest and the sidecar name the file on the other disk
    assert_eq!(i.model_entries(), vec!["plinth.import.json".to_string(), "plinth.manifest.json".to_string()]);

    let found = library_shards_in(i.fx.tiers, &i.fx.lib, None).unwrap();
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].path, i.source, "the file where its bytes are, not a path inside the library");
    assert_eq!(found[0].check.state, State::Old, "the import recorded this content's digest, so no read is needed");
    assert_eq!(found[0].check.tier.map(|p| p.tier), Some(i.fx.tier.tier));

    // the patch is offered for that very file, on the volume it is on
    let at_file = fs4::available_space(i.source.parent().unwrap()).unwrap();
    let p = plan_in(i.fx.tiers, &i.fx.lib, &found[0].path, false, None).unwrap();
    assert_eq!(p.path, i.source);
    assert_eq!(p.mode, Mode::Safe);
    // the plan reads the free space where the file is (a second reading of the same folder moves by a few KB as the disk is used)
    assert!(p.free_bytes.abs_diff(at_file) < 1 << 26, "the free space of the file's own folder: plan {} Vs {} now", p.free_bytes, at_file);
    assert_eq!(p.links, Some(1), "the user's own copy is unshared, so the in-place route is allowed when the space is short");
}

#[test]
fn a_shard_imported_from_another_volume_whose_source_is_gone_is_not_offered() {
    let i = imported();
    std::fs::remove_file(&i.source).unwrap();
    // the sidecar still names it, but the file is not there: nothing unreadable is offered
    let found = library_shards_in(i.fx.tiers, &i.fx.lib, None).unwrap();
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn an_imported_shard_with_the_tier_name_and_size_and_other_content_is_not_that_tier() {
    // same name, same size, other bytes: another model's file copied to the user's folder
    let f = fx();
    let mut other = f.src.clone();
    other[0] ^= 0x01;
    let i = imported_with(&other);

    let found = library_shards_in(i.fx.tiers, &i.fx.lib, None).unwrap();
    assert_eq!(found.len(), 1, "the name and size are still the tier's, so it is still a candidate: {found:?}");
    assert_eq!(found[0].check.state, State::NotOurs, "its content is neither shard of the tier");
    assert!(found[0].check.tier.is_none(), "same name and same size must not be reported as the tier");
    assert_eq!(found[0].check.candidate.map(|p| p.tier), Some(i.fx.tier.tier));
    // and a plan refuses it, naming the tier whose name and size it has, and touching nothing
    let e = plan_in(i.fx.tiers, &i.fx.lib, &found[0].path, false, None).unwrap_err();
    let msg = e.to_string();
    assert!(msg.contains("unknown file") && msg.contains(i.fx.tier.tier), "{msg}");
    assert_eq!(std::fs::read(&i.source).unwrap(), other, "the user's file is untouched");
}

#[test]
fn the_dry_run_of_an_imported_shard_reads_it_and_writes_nothing() {
    let i = imported();
    let before = i.source_entries();
    let found = library_shards_in(i.fx.tiers, &i.fx.lib, None).unwrap();
    let p = plan_in(i.fx.tiers, &i.fx.lib, &found[0].path, true, None).unwrap();
    assert_eq!((p.path.clone(), p.mode), (i.source.clone(), Mode::InPlace));
    // nothing was written beside the user's shard: no journal, no temporary copy, the bytes and the folder as they were
    assert!(!journal_path(&i.source).exists(), "a dry run left a journal beside the user's file");
    assert!(!temp_path(&i.source).exists(), "a dry run left a second copy beside the user's file");
    assert_eq!(std::fs::read(&i.source).unwrap(), i.fx.src, "the user's file is untouched");
    assert_eq!(i.source_entries(), before, "nothing was written in the user's folder");
    assert_eq!(i.model_entries(), vec!["plinth.import.json".to_string(), "plinth.manifest.json".to_string()], "and nothing in the library's model folder");
}

#[test]
fn an_in_place_upgrade_of_an_imported_shard_patches_the_users_own_file() {
    let i = imported();
    let before = i.source_entries();
    let d = FakeDownloader { body: i.fx.patch.clone(), budget: None };
    let out = upgrade_in(i.fx.tiers, &i.fx.lib, &i.source, Mode::InPlace, None, &d, &NoProgress).unwrap();
    assert_eq!((out.path.clone(), out.mode), (i.source.clone(), Mode::InPlace), "the patch is written through the user's own file");
    assert_eq!(std::fs::read(&i.source).unwrap(), i.fx.dst, "the bytes on the user's disk are the new shard");
    assert!(!journal_path(&i.source).exists() && !temp_path(&i.source).exists(), "neither the journal nor a copy is left beside it");
    assert_eq!(i.source_entries(), before, "the user's folder holds its one file, and nothing new");
    assert_eq!(model_digest::known(&i.fx.lib, &i.source).as_deref(), Some(i.fx.tier.new_sha256), "the new content is recorded for that path");
    assert_eq!(
        i.model_entries(),
        vec!["plinth.import.json".to_string(), "plinth.manifest.json".to_string()],
        "nothing is written in the library's model folder"
    );
}

#[test]
fn a_failed_in_place_upgrade_of_an_imported_shard_leaves_the_users_file_untouched() {
    let i = imported();
    let before = i.source_entries();
    // the header promises the pinned new hash, the payload rebuilds something else: the write happens, the check fails, the journal
    // puts the user's bytes back
    let mut bad = i.fx.dst.clone();
    bad[1000] ^= 0xff;
    let patch = patch_with(&i.fx.src, &bad, &SPANS, Some(i.fx.tier.new_sha256));
    let d = FakeDownloader { body: patch, budget: None };
    let e = upgrade_in(i.fx.tiers, &i.fx.lib, &i.source, Mode::InPlace, None, &d, &NoProgress).unwrap_err();
    assert!(matches!(e, Error::HashMismatch { .. }), "{e}");
    assert_eq!(std::fs::read(&i.source).unwrap(), i.fx.src, "the file on the user's disk is the old shard again");
    assert!(!journal_path(&i.source).exists(), "the journal is gone once the bytes are restored");
    assert_eq!(i.source_entries(), before, "the user's folder is as it was");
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
fn a_journal_that_could_not_be_deleted_keeps_its_charge() {
    // the post-upgrade delete can fail (a program opened the journal); its bytes are still on the disk, so its charge stays
    let f = fx();
    let budget = Budget::new(f.lib.root(), 1 << 30);
    let tmp = journal_path(&f.path);
    std::fs::write(&tmp, b"0123456789").unwrap();
    let t = budget.begin("mtp journal", 0).unwrap();
    t.wrote(10).unwrap();
    t.charge_path(&tmp, 10).unwrap();
    t.finish().unwrap();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let held = OpenOptions::new().read(true).share_mode(0).open(&tmp).unwrap();
        assert!(!delete_and_give_back(Some(&budget), &tmp, "the MTP journal was deleted after the upgrade"));
        assert_eq!(budget.used().unwrap(), 10, "a file that is still there keeps its charge");
        drop(held);
    }
    assert!(delete_and_give_back(Some(&budget), &tmp, "the MTP journal was deleted after the upgrade"));
    assert_eq!(budget.used().unwrap(), 0);
}

// ---- round 11: links read from the held handle, one occupancy lock, one journal handle, the retired journal's charge ----

/// A downloader that also adds a hard link to the model while it "downloads" the patch: the state a plan saw can change before the
/// write, so the write must look again.
struct LinkingDownloader {
    body: Vec<u8>,
    link: PathBuf,
    to: PathBuf,
}

impl Downloader for LinkingDownloader {
    fn download(&self, req: &DownloadRequest, _: &dyn Progress) -> crate::error::Result<()> {
        std::fs::create_dir_all(req.dest.parent().unwrap()).unwrap();
        std::fs::write(&req.dest, &self.body).unwrap();
        std::fs::create_dir_all(self.link.parent().unwrap()).unwrap();
        std::fs::hard_link(&self.to, &self.link).unwrap();
        Ok(())
    }
}

#[test]
fn a_link_added_after_the_plan_refuses_the_in_place_write() {
    let f = fx();
    record(&f, f.tier.old_sha256);
    let p = plan_in(f.tiers, &f.lib, &f.path, true, Some(u64::MAX)).unwrap();
    assert_eq!(p.mode, Mode::InPlace, "the plan saw an unshared file");
    let blob = f.lib.root().join("store/ab/late-new-shard");
    let d = LinkingDownloader { body: f.patch.clone(), link: blob.clone(), to: f.path.clone() };
    let e = upgrade_in(f.tiers, &f.lib, &f.path, Mode::InPlace, None, &d, &NoProgress).unwrap_err();
    assert!(e.to_string().contains("hard links"), "{e}");
    assert!(e.to_string().contains("safe route"), "{e}");
    assert_eq!(std::fs::read(&f.path).unwrap(), f.src, "nothing was written to the model");
    assert!(!journal_path(&f.path).exists(), "the journal of a refused write is not left behind");
    assert_eq!(std::fs::read(&blob).unwrap(), f.src, "the other link is the same untouched bytes");
}

#[test]
fn a_journal_that_meets_a_shared_new_shard_is_refused_and_left_alone() {
    let f = fx();
    let (_patch, _) = write_valid_journal(&f);
    // the crash left the whole new shard behind, and the path is now a store blob's hard link (a re-downloaded shard materialised by
    // the downloader): the dry run could reconstruct the old digest, but writing would change the blob and every other link
    std::fs::write(&f.path, &f.dst).unwrap();
    let blob = f.lib.root().join("store/ab/new-shard");
    std::fs::create_dir_all(blob.parent().unwrap()).unwrap();
    std::fs::hard_link(&f.path, &blob).unwrap();
    let e = recover_with(f.tiers, &f.lib, &f.path, &NoProgress).unwrap_err();
    assert!(e.to_string().contains("not applicable"), "{e}");
    assert!(e.to_string().contains("hard links"), "{e}");
    assert!(e.to_string().contains("can be deleted"), "{e}");
    assert_eq!(std::fs::read(&f.path).unwrap(), f.dst, "no byte was written");
    assert_eq!(std::fs::read(&blob).unwrap(), f.dst, "the store's blob is unchanged");
    assert!(journal_path(&f.path).exists(), "the journal is kept as not applicable");
    // with the other link gone the same journal is the file's own again and restores it
    std::fs::remove_file(&blob).unwrap();
    let r = recover_with(f.tiers, &f.lib, &f.path, &NoProgress).unwrap().expect("the journal is replayed");
    assert_eq!(r.sha256, f.tier.old_sha256);
    assert_eq!(std::fs::read(&f.path).unwrap(), f.src);
    assert!(!journal_path(&f.path).exists());
}

#[test]
fn a_start_and_a_maintenance_never_hold_the_same_file_together() {
    let f = fx();
    let start = start_lock(&f.path).unwrap();
    assert_eq!(start.kind(), LockKind::Start);
    // maintenance first is refused while the start holds it
    let e = maintenance_lock(&f.path).unwrap_err();
    assert!(e.to_string().contains("in use"), "{e}");
    // two starts share the lock (Plinth allows one instance, but the lock itself is a shared one)
    let second = start_lock(&f.path).unwrap();
    drop((start, second));
    let maint = maintenance_lock(&f.path).unwrap();
    assert_eq!(maint.kind(), LockKind::Maintenance);
    // a start is refused while maintenance holds it
    let e = start_lock(&f.path).unwrap_err();
    assert!(e.to_string().contains("being replaced"), "{e}");
    drop(maint);
    assert!(start_lock(&f.path).is_ok(), "the lock is released with the guard");
    // the model-level entry the host uses takes one shared lock per shard
    let locks = start_locks(&model_files(&f.path)).unwrap();
    assert_eq!(locks.len(), 1);
    assert!(maintenance_lock(&f.path).is_err());
    // another file is not affected
    let other = f.path.with_file_name("other.gguf");
    std::fs::write(&other, b"x").unwrap();
    assert!(maintenance_lock(&other).is_ok());
}

/// The cross-process half: this test binary, started again with `MTP_LOCK_HELPER_*` set, takes a lock and prints `held`; as a normal
/// test (no environment) it does nothing.
#[test]
fn lock_holder_child() {
    let Ok(path) = std::env::var("MTP_LOCK_HELPER_PATH") else { return };
    let kind = std::env::var("MTP_LOCK_HELPER_KIND").unwrap_or_else(|_| "start".into());
    let lock = if kind == "maintenance" {
        maintenance_lock(Path::new(&path)).expect("the helper takes the exclusive lock")
    } else {
        start_lock(Path::new(&path)).expect("the helper takes the shared lock")
    };
    println!("held {}", lock.kind() as u8);
    std::io::stdout().flush().unwrap();
    std::thread::sleep(std::time::Duration::from_secs(20));
    drop(lock);
}

fn spawn_lock_holder(path: &Path, kind: &str) -> std::process::Child {
    use std::io::BufRead;
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["mtp::tests::lock_holder_child", "--exact", "--nocapture"])
        .env("MTP_LOCK_HELPER_PATH", path)
        .env("MTP_LOCK_HELPER_KIND", kind)
        // the same lock folder this process uses, so the two really are locking the same lock file
        .env("PLINTH_LOCK_DIR", plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("start the lock helper");
    let out = std::io::BufReader::new(child.stdout.take().unwrap());
    let mut lines = out.lines();
    for line in &mut lines {
        let line = line.unwrap_or_default();
        if line.contains("held") {
            return child;
        }
        if line.contains("panicked") {
            panic!("the lock helper panicked: {line}");
        }
    }
    panic!("the lock helper exited before taking the lock");
}

#[test]
fn a_lock_holds_across_processes_in_both_directions() {
    // The file is outside any library (as a model a CLI runs and an app upgrades may be): each process has its own library, and no
    // library is part of the lock's name, so both find the same lock.
    let dir = tempfile::tempdir().unwrap();
    let external = dir.path().join("outside-any-library.gguf");
    std::fs::write(&external, b"GGUF").unwrap();
    let _lib_a = Library::new(dir.path().join("library-a"));
    let _lib_b = Library::new(dir.path().join("library-b"));
    // a start in another process refuses this process's maintenance
    let mut child = spawn_lock_holder(&external, "start");
    let e = maintenance_lock(&external).unwrap_err();
    assert!(e.to_string().contains("in use"), "{e}");
    let _ = child.kill();
    let _ = child.wait();
    // and a maintenance in another process refuses this process's start
    let mut child = spawn_lock_holder(&external, "maintenance");
    let e = start_lock(&external).unwrap_err();
    assert!(e.to_string().contains("being replaced"), "{e}");
    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn the_same_file_through_a_hard_link_or_another_library_has_one_lock() {
    let f = fx();
    // the model and a store blob are one file with two names (the downloader materialises models that way)
    let link = f.lib.root().join("store/ab/same-bytes.gguf");
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    std::fs::hard_link(&f.path, &link).unwrap();
    let start = start_lock(&f.path).unwrap();
    let e = maintenance_lock(&link).unwrap_err();
    assert!(e.to_string().contains("in use"), "{e}");
    drop(start);
    let maint = maintenance_lock(&link).unwrap();
    let e = start_lock(&f.path).unwrap_err();
    assert!(e.to_string().contains("being replaced"), "{e}");
    drop(maint);
    // and the path goes through another library, which makes no difference
    let other_lib = tempfile::tempdir().unwrap();
    let _other = Library::new(other_lib.path());
    let start = start_lock(&link).unwrap();
    assert!(maintenance_lock(&f.path).is_err(), "still one lock, whatever library is asking");
    drop(start);
    // a copy is another file (another identity), so it has its own lock
    let copy = f.lib.root().join("models/a-copy.gguf");
    std::fs::copy(&f.path, &copy).unwrap();
    let _copy_lock = maintenance_lock(&copy).unwrap();
    assert!(maintenance_lock(&f.path).is_ok(), "the original is not the copy");
}

/// Tries to replace the journal while the recovery runs: while the protected handle is held the rename must fail (Windows), and the
/// bytes that are written are the verified ones.
struct ReplaceJournal {
    journal: PathBuf,
    replaced: AtomicBool,
}

impl Progress for ReplaceJournal {
    fn event(&self, _: ProgressEvent) {
        if std::fs::rename(&self.journal, self.journal.with_extension("bak")).is_ok() {
            self.replaced.store(true, Ordering::SeqCst);
        }
    }
    fn cancelled(&self) -> bool {
        false
    }
}

#[test]
fn a_journal_cannot_be_replaced_between_the_check_and_the_replay() {
    let f = fx();
    let (patch, _) = write_valid_journal(&f);
    patch_one_range(&patch, &f.path);
    let sink = ReplaceJournal { journal: journal_path(&f.path), replaced: AtomicBool::new(false) };
    let r = recover_with(f.tiers, &f.lib, &f.path, &sink).unwrap().expect("the journal is replayed");
    assert_eq!(r.sha256, f.tier.old_sha256);
    assert_eq!(std::fs::read(&f.path).unwrap(), f.src, "the verified bytes are the ones that were written");
    #[cfg(windows)]
    {
        assert!(!sink.replaced.load(Ordering::SeqCst), "the protected journal handle refuses the replace");
        assert!(!journal_path(&f.path).exists());
    }
}

#[test]
fn a_retired_journal_takes_its_charge_and_the_deferred_delete_refunds_it_once() {
    let f = fx();
    let budget = Budget::new(f.lib.root(), 1 << 30);
    let journal = journal_path(&f.path);
    let done = journal_done_path(&f.path);
    std::fs::write(&journal, b"0123456789").unwrap();
    let t = budget.begin("mtp journal", 0).unwrap();
    t.wrote(10).unwrap();
    t.charge_path(&journal, 10).unwrap();
    t.finish().unwrap();
    assert!(retire_journal(Some(&budget), &journal, &f.path));
    assert!(!journal.exists() && done.exists(), "the used journal went to .done");
    let charged = budget.charged_paths().unwrap();
    let ends = |p: &str, s: &str| p.to_lowercase().ends_with(s);
    assert!(!charged.iter().any(|(p, _)| ends(p, ".gguf.mtp-journal")), "the old path has no record any more: {charged:?}");
    assert!(charged.iter().any(|(p, b)| ends(p, ".gguf.mtp-journal.done") && *b == 10), "the charge moved with the file: {charged:?}");
    // the deferred delete gives back exactly the charged bytes, and a second delete gives back nothing
    assert!(delete_and_give_back(Some(&budget), &done, "an MTP journal that was already used was deleted"));
    assert_eq!(budget.used().unwrap(), 0);
    let _ = delete_and_give_back(Some(&budget), &done, "an MTP journal that was already used was deleted");
    assert_eq!(budget.used().unwrap(), 0, "never refunded twice");
}

#[test]
fn a_lock_taken_while_the_path_is_replaced_locks_the_file_the_path_names_now() {
    let f = fx();
    // another name for the old bytes, so the test can tell whether the old identity is still locked afterwards
    let old_link = f.lib.root().join("store/ab/old-identity.gguf");
    std::fs::create_dir_all(old_link.parent().unwrap()).unwrap();
    std::fs::hard_link(&f.path, &old_link).unwrap();
    let old_identity = identity_of(&f.path).unwrap();
    let replacement = f.lib.root().join("models/replacement.gguf");
    std::fs::write(&replacement, b"a different file").unwrap();
    let new_identity = identity_of(&replacement).unwrap();
    assert_ne!(old_identity, new_identity, "a new file is a new identity");
    let pause = std::sync::Arc::new(test_hooks::Pause::default());
    test_hooks::pause_next_acquire(&f.path, pause.clone());
    // the acquisition runs on its own thread, and a thread's throw-away lock folder is its own: hand this thread the fixture's
    // folder, or it would lock in the process-wide fallback and not see this test's locks
    let lock_dir = plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
    let path = f.path.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    let t = std::thread::spawn(move || {
        plinth_runtime::filelock::test_hooks::use_lock_dir_on_this_thread(lock_dir);
        let locked = maintenance_lock(&path).map(|l| l.identity());
        tx.send(locked).unwrap();
    });
    pause.wait_paused(); // the lock of the old identity is held; the path has not been checked yet
    std::fs::rename(&replacement, &f.path).unwrap(); // the directory entry now names another file
    pause.resume();
    let locked = rx.recv().unwrap().expect("the acquisition retries on the new file");
    t.join().unwrap();
    assert_eq!(locked, new_identity, "the lock is the identity the path names now, not the one it named a moment ago");
    // the retry let go of the old identity: its other name can be locked, and the new file's lock was released with the guard
    assert!(maintenance_lock(&old_link).is_ok(), "the old identity is not held any more");
    assert!(maintenance_lock(&f.path).is_ok());
}
