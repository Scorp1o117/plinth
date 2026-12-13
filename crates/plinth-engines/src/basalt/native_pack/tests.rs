use super::*;
use crate::adapter::NoProgress;
#[cfg(windows)]
use crate::bpdelta::delete_unfinished;
use plinth_core::msg::HasCode;
use crate::download::RuntimeDownloader;
use plinth_runtime::budget::{Budget, Deleted};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;

fn sha(b: &[u8]) -> String {
    hex::encode(Sha256::digest(b))
}

fn leak(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

/// A syntactically valid patch for `src` -> `dst`, with the named records (offsets and lengths) whose payloads come from `dst`.
fn patch_for(src: &[u8], dst: &[u8], records: &[(u64, u64)]) -> Vec<u8> {
    patch_with(src, dst, records, None)
}

fn patch_with(src: &[u8], dst: &[u8], records: &[(u64, u64)], dst_sha: Option<&str>) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&Sha256::digest(src));
    let dh = dst_sha.map_or_else(|| sha(dst), str::to_string);
    out.extend_from_slice(&hex::decode(dh).unwrap());
    out.extend_from_slice(&(dst.len() as u64).to_le_bytes());
    out.extend_from_slice(&(records.len() as u64).to_le_bytes());
    for (at, len) in records {
        // each record header is followed by the payload that replaces those source bytes
        out.extend_from_slice(&at.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&dst[*at as usize..(*at + *len) as usize]);
    }

    out
}

/// A free space reading no real drive has to meet, so the reserve check is never the thing a test trips over.
fn roomy() -> Limits {
    Limits::default().with_free_space(1 << 50)
}

fn files(src: &[u8], patch: &[u8]) -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
    let t = tempfile::tempdir().unwrap();
    let s = t.path().join("base.basalt");
    let p = t.path().join("delta.bin");
    let d = t.path().join("out.basalt");
    std::fs::write(&s, src).unwrap();
    std::fs::write(&p, patch).unwrap();
    (t, s, p, d)
}

#[test]
fn a_good_patch_reconstructs_the_file_and_leaves_no_partial() {
    let src = b"hello world, this is the official base pack";
    // only the recorded spans differ: every byte they do not cover comes from the source
    let mut dst = src.to_vec();
    dst[0..5].copy_from_slice(b"HELLO");
    dst[12..18].copy_from_slice(b" WORLD");
    dst[25..33].copy_from_slice(b"OFFICIAL");
    let patch = patch_for(src, &dst, &[(0, 5), (12, 6), (25, 8)]);
    let (_t, s, p, d) = files(src, &patch);
    let r = apply(&s, &p, &d, &sha(&dst), Some(&sha(src)), &roomy(), &NoProgress).unwrap();
    assert_eq!(std::fs::read(&d).unwrap(), dst);
    assert_eq!(r.dst_sha256, sha(&dst));
    assert_eq!(r.src_sha256, sha(src));
    assert!(!partial_path(&d).exists());
    // the source is only read
    assert_eq!(std::fs::read(&s).unwrap(), src);
}

#[test]
fn a_patch_without_records_copies_the_whole_source() {
    let src = b"the same file, unchanged";
    let patch = patch_for(src, src, &[]);
    let (_t, s, p, d) = files(src, &patch);
    apply(&s, &p, &d, &sha(src), Some(&sha(src)), &roomy(), &NoProgress).unwrap();
    assert_eq!(std::fs::read(&d).unwrap(), src);
}

#[test]
fn a_wrong_magic_is_refused_and_nothing_is_written() {
    let src = b"0123456789abcdef";
    let mut patch = patch_for(src, src, &[(0, 2)]);
    patch[0] = b'X';
    let (_t, s, p, d) = files(src, &patch);
    let e = apply(&s, &p, &d, &sha(src), None, &roomy(), &NoProgress).unwrap_err();
    assert!(e.to_string().contains("BPDELTA1"), "{e}");
    assert!(!d.exists() && !partial_path(&d).exists());
}

#[test]
fn a_patch_for_another_source_hash_is_refused() {
    let src = b"0123456789abcdef";
    let dst = b"ABCDEFGHIJKLMNOP";
    let mut patch = patch_for(src, dst, &[(0, 2)]);
    patch[8..40].fill(0);
    let (_t, s, p, d) = files(src, &patch);
    let e = apply(&s, &p, &d, &sha(dst), Some(&sha(src)), &roomy(), &NoProgress).unwrap_err();
    assert!(e.to_string().contains("not the official base pack") || matches!(e, Error::HashMismatch { .. }), "{e}");
    assert!(!d.exists() && !partial_path(&d).exists());
}

#[test]
fn overlapping_or_out_of_order_records_are_refused() {
    let src = b"0123456789abcdef";
    let dst = b"ABCDEFGHIJKLMNOP";
    let patch = patch_for(src, dst, &[(10, 5), (8, 2)]);
    let (_t, s, p, d) = files(src, &patch);
    let e = apply(&s, &p, &d, &sha(dst), None, &roomy(), &NoProgress).unwrap_err();
    assert!(e.to_string().contains("overlap") || e.to_string().contains("out of order"), "{e}");
    assert!(!d.exists() && !partial_path(&d).exists());
}

#[test]
fn a_record_past_the_end_of_the_file_is_refused() {
    let src = b"0123456789abcdef";
    let dst = b"ABCDEFGHIJKLMNOP";
    // the record names four bytes at 14, past the 16-byte file, with its four payload bytes after it
    let mut patch = Vec::new();
    patch.extend_from_slice(MAGIC);
    patch.extend_from_slice(&Sha256::digest(src));
    patch.extend_from_slice(&hex::decode(sha(dst)).unwrap());
    patch.extend_from_slice(&16u64.to_le_bytes());
    patch.extend_from_slice(&1u64.to_le_bytes());
    patch.extend_from_slice(&14u64.to_le_bytes());
    patch.extend_from_slice(&4u64.to_le_bytes());
    patch.extend_from_slice(b"WXYZ");
    let (_t, s, p, d) = files(src, &patch);
    let e = apply(&s, &p, &d, &sha(dst), None, &roomy(), &NoProgress).unwrap_err();
    assert!(e.to_string().contains("past the"), "{e}");
    assert!(!d.exists() && !partial_path(&d).exists());
}

#[test]
fn trailing_bytes_after_the_last_payload_are_refused() {
    let src = b"0123456789abcdef";
    let dst = b"ABCDEFGHIJKLMNOP";
    let mut patch = patch_for(src, dst, &[(0, 16)]);
    patch.push(0);
    let (_t, s, p, d) = files(src, &patch);
    let e = apply(&s, &p, &d, &sha(dst), None, &roomy(), &NoProgress).unwrap_err();
    assert!(e.to_string().contains("trailing"), "{e}");
    assert!(!d.exists() && !partial_path(&d).exists());
}

#[test]
fn a_truncated_patch_is_refused() {
    let src = b"0123456789abcdef";
    let dst = b"ABCDEFGHIJKLMNOP";
    let mut patch = patch_for(src, dst, &[(0, 16)]);
    patch.pop();
    let (_t, s, p, d) = files(src, &patch);
    let e = apply(&s, &p, &d, &sha(dst), None, &roomy(), &NoProgress).unwrap_err();
    assert!(e.to_string().contains("truncated") || e.to_string().contains("ends before") || e.to_string().contains("cut short"), "{e}");
    assert!(!d.exists() && !partial_path(&d).exists());
}

#[test]
fn a_zero_length_record_is_refused() {
    let src = b"0123456789abcdef";
    let dst = b"ABCDEFGHIJKLMNOP";
    let patch = patch_for(src, dst, &[(0, 0)]);
    let (_t, s, p, d) = files(src, &patch);
    let e = apply(&s, &p, &d, &sha(dst), None, &roomy(), &NoProgress).unwrap_err();
    assert!(e.to_string().contains("no length"), "{e}");
}

#[test]
fn an_output_that_does_not_hash_to_the_published_value_leaves_no_file() {
    let src = b"0123456789abcdef";
    let dst = b"ABCDEFGHIJKLMNOP";
    // the header names another output: the bytes written are verified against it and do not match
    let patch = patch_with(src, dst, &[(0, 16)], Some(&sha(b"another output!!")));
    let (_t, s, p, d) = files(src, &patch);
    let e = apply(&s, &p, &d, &sha(b"another output!!"), None, &roomy(), &NoProgress).unwrap_err();
    assert!(matches!(e, Error::HashMismatch { .. }), "{e}");
    assert!(!d.exists() && !partial_path(&d).exists());
}

#[test]
fn a_patch_naming_another_pack_than_the_pinned_one_is_refused_before_writing() {
    let src = b"0123456789abcdef";
    let dst = b"ABCDEFGHIJKLMNOP";
    let patch = patch_for(src, dst, &[(0, 16)]);
    let (_t, s, p, d) = files(src, &patch);
    let e = apply(&s, &p, &d, &sha(b"not the pack"), None, &roomy(), &NoProgress).unwrap_err();
    assert!(e.to_string().contains("not to the published pack"), "{e}");
    assert!(!d.exists() && !partial_path(&d).exists());
}

#[test]
fn the_write_cap_and_the_free_space_reserve_stop_the_patch_before_it_writes() {
    let src = b"0123456789abcdef";
    let dst = b"ABCDEFGHIJKLMNOP";
    let patch = patch_for(src, dst, &[(0, 16)]);
    let (_t, s, p, d) = files(src, &patch);
    let capped = Limits { cap: Some(8), ..roomy() };
    let e = apply(&s, &p, &d, &sha(dst), None, &capped, &NoProgress).unwrap_err();
    assert_eq!(e.coded().code, plinth_core::msg::Code::ConvertWriteCapReached, "{e}");
    assert!(!d.exists() && !partial_path(&d).exists());
    let reserved = Limits { reserve: 1 << 49, ..Limits::default().with_free_space(1 << 40) };
    let e = apply(&s, &p, &d, &sha(dst), None, &reserved, &NoProgress).unwrap_err();
    assert_eq!(e.coded().code, plinth_core::msg::Code::ConvertSpaceReserveReached, "{e}");
    assert!(!d.exists() && !partial_path(&d).exists());
}

#[test]
fn the_disk_budget_counts_the_output_and_a_failed_run_gives_its_bytes_back() {
    let src = b"0123456789abcdef";
    let dst = b"ABCDEFGHIJKLMNOP";
    let patch = patch_for(src, dst, &[(0, 16)]);
    let (t, s, p, d) = files(src, &patch);
    let budget = Budget::new(t.path(), 8);
    let limits = roomy().with_budget(Some(budget.clone()));
    let e = apply(&s, &p, &d, &sha(dst), None, &limits, &NoProgress).unwrap_err();
    assert!(matches!(e, Error::Budget(_)), "{e}");
    assert!(!d.exists() && !partial_path(&d).exists());
    let used = budget.used().unwrap();
    assert_eq!(used, 0, "what the failed run wrote is given back");
}

/// A finished apply leaves one charge record, on the file that exists: the bytes were charged while they were written to `.partial`,
/// and the record moves with the rename, so deleting the finished pack can give them back once and nothing stays on a dead path.
#[test]
fn a_finished_apply_records_its_charge_on_the_final_path() {
    let src = b"0123456789abcdef";
    let dst = b"ABCDEFGHIJKLMNOP";
    let patch = patch_for(src, dst, &[(0, 16)]);
    let (t, s, p, d) = files(src, &patch);
    let budget = Budget::new(t.path(), 10_000);
    let limits = roomy().with_budget(Some(budget.clone()));
    apply(&s, &p, &d, &sha(dst), None, &limits, &NoProgress).unwrap();
    assert_eq!(budget.used().unwrap(), 16);
    assert_eq!(budget.charged_paths().unwrap(), vec![("out.basalt".to_string(), 16)], "the record is on the file that exists");
    assert_eq!(budget.dead_records().unwrap().count, 0);
    let r = budget.give_back_deleted(&[Deleted { path: d.clone(), freed: 16 }], "cache cleanup").unwrap();
    assert_eq!((r.bytes, budget.used().unwrap()), (16, 0), "the cleanup gives back exactly the charge, once");
    assert_eq!(budget.give_back_deleted(&[Deleted { path: d, freed: 16 }], "cache cleanup").unwrap().bytes, 0);
}

#[test]
fn a_cancelled_run_leaves_neither_the_final_file_nor_the_partial() {
    struct Stop;
    impl Progress for Stop {
        fn event(&self, _: ProgressEvent) {}
        fn cancelled(&self) -> bool {
            true
        }
    }
    let src = b"0123456789abcdef";
    let dst = b"ABCDEFGHIJKLMNOP";
    let patch = patch_for(src, dst, &[(0, 16)]);
    let (_t, s, p, d) = files(src, &patch);
    let e = apply(&s, &p, &d, &sha(dst), None, &roomy(), &Stop).unwrap_err();
    assert!(matches!(e, Error::Cancelled), "{e}");
    assert!(!d.exists() && !partial_path(&d).exists());
}

// ---- the plan and the get ---------------------------------------------------------------------------------------------------

/// A small stand-in for the published pack: same fields, small files. `sha`/`base_sha` are leaked so the spec can hold them.
struct Small {
    base: Vec<u8>,
    pack: Vec<u8>,
    patch: Vec<u8>,
    spec: Spec,
}

fn small() -> Small {
    let base = b"the official base pack, sixteen".to_vec();
    // the pack keeps the base's bytes outside the two recorded spans
    let mut pack = base.clone();
    pack[0..4].copy_from_slice(b"THE ");
    pack[10..18].copy_from_slice(b"PACK NOW");
    let records = [(0u64, 4u64), (10, 8)];
    let patch = patch_for(&base, &pack, &records);
    let spec = Spec {
        repo: "o/native",
        revision: "main",
        file: "native.basalt",
        size: pack.len() as u64,
        sha256: leak(sha(&pack)),
        patch_file: "delta/p.bin",
        patch_size: patch.len() as u64,
        patch_sha256: leak(sha(&patch)),
        patch_chunks: records.len() as u64,
        base_repo: "o/base",
        base_file: "base.basalt",
        base_size: base.len() as u64,
        base_sha256: leak(sha(&base)),
    };
    Small { base, pack, patch, spec }
}

fn lib_with_base(s: &Small) -> (tempfile::TempDir, Library) {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    std::fs::create_dir_all(official_dir(&lib)).unwrap();
    std::fs::write(official_dir(&lib).join(s.spec.base_file), &s.base).unwrap();
    (t, lib)
}

#[test]
fn the_plan_takes_the_patch_route_when_the_official_base_is_there_and_its_digest_matches() {
    let s = small();
    let (_t, lib) = lib_with_base(&s);
    let p = plan_with(&s.spec, &lib, Some(1 << 40), true, &NoProgress).unwrap();
    assert_eq!(p.route, Route::Patch { base: official_dir(&lib).join(s.spec.base_file) });
    assert!(!p.ready);
    assert_eq!((p.download_bytes, p.write_bytes), (s.patch.len() as u64, s.pack.len() as u64));
    assert_eq!(p.peak_bytes, p.download_bytes + p.write_bytes);
    assert!(model_digest::known(&lib, &official_dir(&lib).join(s.spec.base_file)).is_some(), "the base was read once and its digest recorded");
    // a second plan answers from the record
    let again = plan_with(&s.spec, &lib, None, false, &NoProgress).unwrap();
    assert_eq!(again.route, p.route);
    assert_eq!(again.download_bytes, p.download_bytes);
}

#[test]
fn the_plan_takes_the_full_route_when_the_base_is_missing_or_another_file() {
    let s = small();
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let p = plan_with(&s.spec, &lib, None, true, &NoProgress).unwrap();
    assert_eq!(p.route, Route::Full);
    assert_eq!((p.download_bytes, p.write_bytes), (s.pack.len() as u64, 0));
    // a file with the base's name and size but another content is not the official base
    std::fs::create_dir_all(official_dir(&lib)).unwrap();
    let mut other = s.base.clone();
    other[0] ^= 0xff;
    std::fs::write(official_dir(&lib).join(s.spec.base_file), &other).unwrap();
    let p = plan_with(&s.spec, &lib, None, true, &NoProgress).unwrap();
    assert_eq!(p.route, Route::Full, "the digest decides, not the name");
}

#[test]
fn the_plan_is_ready_when_the_published_pack_is_already_recorded() {
    let s = small();
    let (_t, lib) = lib_with_base(&s);
    std::fs::create_dir_all(official_dir(&lib)).unwrap();
    std::fs::write(official_dir(&lib).join(s.spec.file), &s.pack).unwrap();
    model_digest::record(&lib, &official_dir(&lib).join(s.spec.file), s.spec.sha256, model_digest::Origin::Download).unwrap();
    let p = plan_with(&s.spec, &lib, None, true, &NoProgress).unwrap();
    assert!(p.ready && p.download_bytes == 0 && p.write_bytes == 0);
    assert_eq!(p.target, official_dir(&lib).join(s.spec.file));
}

#[test]
fn the_published_pack_is_added_to_the_library_as_a_model_of_its_own_once() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let pack = target(&lib);
    std::fs::create_dir_all(pack.parent().unwrap()).unwrap();
    crate::qwen4_tests::sparse_file(&pack, SIZE_BYTES);
    model_digest::record(&lib, &pack, SHA256, model_digest::Origin::Download).unwrap();
    let entry = install_model(&lib).unwrap();
    assert_eq!(entry, model_entry(&lib));
    assert_eq!(std::fs::metadata(&entry).unwrap().len(), SIZE_BYTES);
    assert_eq!(model_digest::known(&lib, &entry).as_deref(), Some(SHA256));
    assert_eq!(installed_model(&lib), Some(entry.clone()));
    // a second time changes nothing (the hardlink is already the published file)
    let before = std::fs::metadata(&entry).unwrap().modified().unwrap();
    assert_eq!(install_model(&lib).unwrap(), entry);
    assert_eq!(std::fs::metadata(&entry).unwrap().modified().unwrap(), before);
    // a different file at that entry is refused, not overwritten
    std::fs::remove_file(&entry).unwrap();
    std::fs::write(&entry, b"not the pack").unwrap();
    let e = install_model(&lib).unwrap_err();
    assert!(e.to_string().contains("already holds another file"), "{e}");
    assert_eq!(std::fs::read(&entry).unwrap(), b"not the pack");
}

#[test]
fn any_basalt_file_is_the_model_and_only_a_published_digest_is_verified() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let pack = target(&lib);
    std::fs::create_dir_all(pack.parent().unwrap()).unwrap();
    crate::qwen4_tests::sparse_file(&pack, SIZE_BYTES);
    let m = model_files(&pack).unwrap();
    assert!(is_model(&lib, &m), "the published file is a Basalt model");
    assert_eq!(m.name, MODEL_NAME);
    assert!(!is_verified(&lib, &m), "no record yet: nothing has read the bytes");
    model_digest::record(&lib, &pack, SHA256, model_digest::Origin::Download).unwrap();
    assert!(is_verified(&lib, &m), "the published digest on record is what verified means");
    // a GGUF with the same name and tag is not the pack
    let gguf = t.path().join("Qwen4-35B-A3B-abliterated-NVFP4.gguf");
    std::fs::write(&gguf, crate::gguf::testutil::Builder::new().str("general.architecture", "qwen4exp").build()).unwrap();
    let g = ModelFiles { name: m.name.clone(), shards: vec![gguf], total_bytes: 1, facts: Default::default(), companions: vec![] };
    assert!(!is_model(&lib, &g));
    // a `.basalt` of another name and size is still a Basalt model: unverified, and the engine decides at load
    let other = t.path().join("other.basalt");
    std::fs::write(&other, b"BASALTMF").unwrap();
    let o = model_files(&other).unwrap();
    assert!(is_model(&lib, &o), "identity no longer refuses a pack Basalt can be asked to run");
    assert!(!is_verified(&lib, &o));
    assert_eq!(o.name, "other", "an unpublished pack is named by its own stem, not as the pinned model");
}

/// Issue #98: the pack was re-uploaded with only the MTP section changed (same name and size). Both the current
/// published digest and the previous published one are this model; any other digest is another file. The current
/// one stays the download target (`NATIVE.sha256` / `SHA256`).
#[test]
fn both_the_current_and_the_previous_published_pack_digests_are_accepted() {
    let other = "0".repeat(64);
    for known in [SHA256, PREVIOUS_SHA256] {
        assert!(matches_model(FILE, SIZE_BYTES, Some(known)), "{known} must be accepted");
        assert!(is_known_sha256(known));
        assert!(NATIVE.accepts_sha256(known));
    }
    // another digest with the published name and size is the published file's shape, but not its bytes: it downloads
    // again (the digest is the download target) and, as a file the user already has, it is unverified rather than refused
    assert!(matches_model(FILE, SIZE_BYTES, Some(&other)), "the shape is the name, the size and a real SHA-256");
    assert!(!is_known_sha256(&other));
    assert!(!NATIVE.accepts_sha256(&other));
    // name and size still decide too, and an unknown digest is still a preview
    assert!(matches_model(FILE, SIZE_BYTES, None));
    assert!(!matches_model("other.basalt", SIZE_BYTES, Some(SHA256)));
    assert!(!matches_model(FILE, SIZE_BYTES - 1, Some(PREVIOUS_SHA256)));
    assert_eq!(NATIVE.sha256, SHA256, "the current pack stays the download target");
    assert_eq!(KNOWN_SHA256, [SHA256, PREVIOUS_SHA256]);
}

/// Issue #98: a library that already holds the previous published pack (recorded under the old pin) is ready, is
/// installed as a model keeping its own digest, and `installed_model` answers for it — no 34 GB re-download. A
/// third digest at the same paths is still refused.
#[test]
fn the_previous_published_pack_is_ready_installed_and_kept() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let pack = target(&lib);
    std::fs::create_dir_all(pack.parent().unwrap()).unwrap();
    crate::qwen4_tests::sparse_file(&pack, SIZE_BYTES);
    model_digest::record(&lib, &pack, PREVIOUS_SHA256, model_digest::Origin::Download).unwrap();
    // identity and plan: ready with the previous pack, nothing to download
    assert!(is_model(&lib, &model_files(&pack).unwrap()));
    let p = plan(&lib, None, false, &NoProgress).unwrap();
    assert!(p.ready && p.download_bytes == 0 && p.write_bytes == 0, "the previous pack needs no re-download: {p:?}");
    assert_eq!(installed(&lib), Some(pack.clone()));
    // installed as a model of its own, keeping the previous digest on record for the entry
    let entry = install_model(&lib).unwrap();
    assert_eq!(model_digest::known(&lib, &entry).as_deref(), Some(PREVIOUS_SHA256));
    assert_eq!(installed_model(&lib), Some(entry.clone()));
    assert!(is_model(&lib, &model_files(&entry).unwrap()));
    // a third digest at the entry is refused, not overwritten (sparse file keeps this fast)
    std::fs::remove_file(&entry).unwrap();
    let third = t.path().join("third.basalt");
    crate::qwen4_tests::sparse_file(&third, SIZE_BYTES);
    std::fs::rename(&third, &entry).unwrap();
    model_digest::record(&lib, &entry, &"0".repeat(64), model_digest::Origin::Download).unwrap();
    assert!(is_model(&lib, &model_files(&entry).unwrap()), "the entry is still a pack Basalt can be asked to run");
    assert!(!is_verified(&lib, &model_files(&entry).unwrap()), "but it is not the published pack any more");
    assert!(installed_model(&lib).is_none(), "the published pack's entry is not this file");
    let e = install_model(&lib).unwrap_err();
    assert!(e.to_string().contains("already holds another file"), "{e}");
    // and a third digest recorded for the target file itself makes the plan not ready: the target is the download's
    // own destination, so bytes that are not the published ones are fetched again (the integrity check stays)
    model_digest::record(&lib, &pack, &"0".repeat(64), model_digest::Origin::Download).unwrap();
    let p = plan(&lib, None, false, &NoProgress).unwrap();
    assert!(!p.ready, "another digest at the target path is not ready");
}

#[test]
fn installed_answers_only_for_the_published_size_and_the_record_of_that_file() {
    let s = small();
    let (_t, lib) = lib_with_base(&s);
    assert!(installed_with(&lib, &s.spec).is_none());
    std::fs::create_dir_all(official_dir(&lib)).unwrap();
    let target = official_dir(&lib).join(s.spec.file);
    std::fs::write(&target, &s.pack).unwrap();
    assert!(installed_with(&lib, &s.spec).is_none(), "no record yet");
    model_digest::record(&lib, &target, s.spec.sha256, model_digest::Origin::Download).unwrap();
    assert_eq!(installed_with(&lib, &s.spec), Some(target.clone()));
    // another size is not the published pack, even with a record under the same path
    std::fs::write(&target, b"short").unwrap();
    model_digest::record(&lib, &target, s.spec.sha256, model_digest::Origin::Download).unwrap();
    assert!(installed_with(&lib, &s.spec).is_none());
}

/// A server that answers HEAD and GET with the whole body, as the download tests use.
fn serve(body: Vec<u8>) -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { return };
            let body = body.clone();
            std::thread::spawn(move || {
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut head = false;
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    head |= line.starts_with("HEAD");
                }
                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                if !head {
                    let _ = s.write_all(&body);
                }
            });
        }
    });
    format!("http://{addr}/file.bin")
}

#[test]
fn the_full_route_downloads_the_pack_checks_it_and_records_its_digest() {
    let s = small();
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let mut plan = plan_with(&s.spec, &lib, None, true, &NoProgress).unwrap();
    assert_eq!(plan.route, Route::Full);
    plan.urls = Some(vec![serve(s.pack.clone())]);
    let d = RuntimeDownloader::new(lib.root()).unwrap();
    let r = get(&lib, &plan, &d, None, &roomy(), &NoProgress).unwrap();
    assert_eq!(r.route, "full");
    assert_eq!(std::fs::read(&plan.target).unwrap(), s.pack);
    assert_eq!(model_digest::known(&lib, &plan.target).as_deref(), Some(s.spec.sha256));
    assert_eq!(r.downloaded_bytes, s.pack.len() as u64);
    // what was got is what the plan then says is ready
    let after = plan_with(&s.spec, &lib, None, false, &NoProgress).unwrap();
    assert!(after.ready);
}

struct NoDownloader;
impl Downloader for NoDownloader {
    fn download(&self, req: &DownloadRequest, _: &dyn Progress) -> crate::error::Result<()> {
        panic!("no download was expected, but {} was asked for", req.dest.display())
    }
}

#[test]
fn the_patch_route_applies_the_downloaded_patch_and_records_the_output() {
    let s = small();
    let (_t, lib) = lib_with_base(&s);
    let mut plan = plan_with(&s.spec, &lib, None, true, &NoProgress).unwrap();
    assert!(matches!(plan.route, Route::Patch { .. }));
    // the patch is served, downloaded to the library's downloads and applied; the result is the published pack
    plan.urls = Some(vec![serve(s.patch.clone())]);
    let d = RuntimeDownloader::new(lib.root()).unwrap();
    let r = get(&lib, &plan, &d, None, &Limits::capped(s.spec.size), &NoProgress).unwrap();
    assert_eq!(r.route, "patch");
    assert_eq!(std::fs::read(&plan.target).unwrap(), s.pack);
    assert_eq!(model_digest::known(&lib, &plan.target).as_deref(), Some(s.spec.sha256));
    assert!(!lib.downloads_dir().join("basalt-p3-delta.bin").exists(), "the patch is removed once the pack is there");
    assert!(plan_with(&s.spec, &lib, None, false, &NoProgress).unwrap().ready);
    // a local patch file is used as it is (the one real proof)
    let t2 = tempfile::tempdir().unwrap();
    let lib2 = Library::new(t2.path().join("lib"));
    std::fs::create_dir_all(official_dir(&lib2)).unwrap();
    std::fs::write(official_dir(&lib2).join(s.spec.base_file), &s.base).unwrap();
    let p2 = plan_with(&s.spec, &lib2, None, true, &NoProgress).unwrap();
    let patch_file = t2.path().join("local-patch.bin");
    std::fs::write(&patch_file, &s.patch).unwrap();
    let r2 = get(&lib2, &p2, &NoDownloader, Some(&patch_file), &roomy(), &NoProgress).unwrap();
    assert_eq!(r2.downloaded_bytes, 0);
    assert_eq!(std::fs::read(&p2.target).unwrap(), s.pack);
    assert!(patch_file.exists(), "a local patch is not the library's to delete");
}

/// The full route charges the pack through the downloader and records where it went: the file that exists, so a cleanup of it gives
/// the bytes back once.
#[test]
fn the_full_route_records_the_downloaded_pack_on_its_path() {
    let s = small();
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let mut plan = plan_with(&s.spec, &lib, None, true, &NoProgress).unwrap();
    plan.urls = Some(vec![serve(s.pack.clone())]);
    let budget = Budget::new(lib.root(), 1 << 30);
    let d = RuntimeDownloader::new(lib.root()).unwrap().with_budget(Some(budget.clone()));
    get(&lib, &plan, &d, None, &roomy().with_budget(Some(budget.clone())), &NoProgress).unwrap();
    assert_eq!(budget.used().unwrap(), s.pack.len() as u64);
    assert_eq!(budget.charged_paths().unwrap(), vec![("official/basalt/native.basalt".to_string(), s.pack.len() as u64)]);
    assert_eq!(budget.dead_records().unwrap().count, 0);
    let pack = official_dir(&lib).join(&s.spec.file);
    let r = budget.give_back_deleted(&[Deleted { path: pack, freed: s.pack.len() as u64 }], "cache cleanup").unwrap();
    assert_eq!((r.bytes, budget.used().unwrap()), (s.pack.len() as u64, 0));
}

/// The patch route charges what it downloads and what it rebuilds: the patch's record is given back with the file as soon as the pack
/// is built (it is deleted right there), and the pack's record stays on the file that exists.
#[test]
fn the_patch_route_records_the_pack_and_gives_the_patch_back_when_it_is_deleted() {
    let s = small();
    let (_t, lib) = lib_with_base(&s);
    let mut plan = plan_with(&s.spec, &lib, None, true, &NoProgress).unwrap();
    plan.urls = Some(vec![serve(s.patch.clone())]);
    let budget = Budget::new(lib.root(), 1 << 30);
    let d = RuntimeDownloader::new(lib.root()).unwrap().with_budget(Some(budget.clone()));
    get(&lib, &plan, &d, None, &Limits::capped(s.spec.size).with_budget(Some(budget.clone())), &NoProgress).unwrap();
    assert_eq!(budget.used().unwrap(), s.pack.len() as u64, "the patch's bytes went back with the file, the pack's stay");
    assert_eq!(budget.charged_paths().unwrap(), vec![("official/basalt/native.basalt".to_string(), s.pack.len() as u64)]);
    assert_eq!(budget.dead_records().unwrap().count, 0);
    assert!(!lib.downloads_dir().join("basalt-p3-delta.bin").exists());
}

/// A downloader that behaves like the real one for an asset resumed from a part written before the ledger: it writes the file and
/// charges only the bytes this run wrote (the real downloader leaves that record on its part file and moves it to the destination).
struct ResumedPatch {
    budget: Budget,
    charged: u64,
    body: Vec<u8>,
}

impl Downloader for ResumedPatch {
    fn download(&self, req: &DownloadRequest, _: &dyn Progress) -> crate::error::Result<()> {
        let m = self.budget.begin("download the Basalt patch", self.charged).unwrap();
        m.wrote(self.charged).unwrap();
        m.charge_path(&req.dest, self.charged).unwrap();
        drop(m); // finish: the bytes and their record reach the ledger
        if let Some(p) = req.dest.parent() {
            std::fs::create_dir_all(p).map_err(|e| crate::error::Error::Io { path: p.to_path_buf(), source: e })?;
        }
        std::fs::write(&req.dest, &self.body).map_err(|e| crate::error::Error::Io { path: req.dest.clone(), source: e })?;
        Ok(())
    }
}

/// A patch download that was resumed from a part written before the ledger charged only what this run wrote: deleting the patch
/// after the pack is built gives back exactly that, and the rest of the file was never charged and is never refunded.
#[test]
fn a_patch_download_that_charged_part_of_it_is_given_back_for_that_part_only() {
    let s = small();
    let (_t, lib) = lib_with_base(&s);
    let plan = plan_with(&s.spec, &lib, None, true, &NoProgress).unwrap();
    assert!(matches!(plan.route, Route::Patch { .. }));
    let budget = Budget::new(lib.root(), 1 << 30);
    let charged = s.patch.len() as u64 / 2;
    let d = ResumedPatch { budget: budget.clone(), charged, body: s.patch.clone() };
    get(&lib, &plan, &d, None, &Limits::capped(s.spec.size).with_budget(Some(budget.clone())), &NoProgress).unwrap();
    // with a record of the whole patch size this would be pack minus half the patch
    assert_eq!(budget.used().unwrap(), s.pack.len() as u64, "only the rebuilt pack stays counted");
    assert_eq!(budget.charged_paths().unwrap(), vec![("official/basalt/native.basalt".to_string(), s.pack.len() as u64)]);
    assert_eq!(budget.dead_records().unwrap().count, 0);
    assert!(!lib.downloads_dir().join("basalt-p3-delta.bin").exists());
}

/// A partial that cannot be deleted still holds its bytes: nothing is given back for it and its record stays, so a byte is never
/// counted as gone while it is still on disk (and a later delete or cleanup gives it back once).
#[cfg(windows)]
#[test]
fn a_partial_that_could_not_be_deleted_keeps_its_bytes_and_its_record() {
    use std::os::windows::fs::OpenOptionsExt;
    let src = b"0123456789abcdef";
    let dst = b"ABCDEFGHIJKLMNOP";
    let patch = patch_for(src, dst, &[(0, 16)]);
    let (t, _s, _p, d) = files(src, &patch);
    let budget = Budget::new(t.path(), 10_000);
    let limits = roomy().with_budget(Some(budget.clone()));
    let partial = partial_path(&d);
    std::fs::write(&partial, vec![0u8; 16]).unwrap();
    {
        // the run that wrote into the partial, and what its meter charged for it
        let m = budget.begin("basalt native pack", 16).unwrap();
        m.wrote(16).unwrap();
        m.charge_path(&partial, 16).unwrap();
    }
    // an open handle that shares nothing keeps the file from being deleted, as another program holding it would
    let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(&partial).unwrap();
    delete_unfinished(&limits, &partial, None, "a failed Basalt patch output was deleted");
    assert!(partial.exists(), "the delete failed, so the file is still there");
    assert_eq!(budget.used().unwrap(), 16, "bytes that are still on disk stay counted");
    assert_eq!(budget.charged_paths().unwrap(), vec![("out.basalt.partial".to_string(), 16)], "and keep their record");
    // once nothing holds it, the bytes really leave the disk and go back, once
    drop(held);
    delete_unfinished(&limits, &partial, None, "a failed Basalt patch output was deleted");
    assert!(!partial.exists());
    assert_eq!(budget.used().unwrap(), 0);
    assert!(budget.charged_paths().unwrap().is_empty());
}

#[test]
fn the_native_pack_states_its_own_length_and_never_an_assumed_one() {
    // Issue #279: a `.basalt` pack states the context it was built for in its own `meta` section, and Plinth reads that
    // instead of assuming a number. A pack whose header cannot be read keeps the pinned model's shape and says nothing
    // about the context, so the parameters screen shows an unknown length rather than a ceiling that looks like the
    // model's own.
    let t = tempfile::tempdir().unwrap();
    let p = t.path().join(FILE);
    std::fs::write(&p, b"pack").unwrap();
    let m = model_files(&p).unwrap();
    assert_eq!(m.facts.context_length, None, "a pack that states nothing states no length");
    assert_eq!(m.facts.architecture.as_deref(), Some("qwen4exp"));
    assert_eq!(m.facts.block_count, Some(crate::qwen4::PINNED_BLOCK_COUNT));
}

#[test]
fn the_hash_of_a_file_is_the_same_read_only_and_recorded() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let f = t.path().join("a.bin");
    std::fs::write(&f, b"abc").unwrap();
    assert_eq!(hash_file(&f, &NoProgress).unwrap(), sha(b"abc"));
    assert!(model_digest::known(&lib, &f).is_none(), "the read-only form records nothing");
    assert_eq!(digest(&lib, &f, true, &NoProgress).unwrap(), sha(b"abc"));
    assert_eq!(model_digest::known(&lib, &f), Some(sha(b"abc")));
}
