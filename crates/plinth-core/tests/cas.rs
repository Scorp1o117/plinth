mod common;

use std::fs;

use common::*;
use plinth_core::cas::{Cas, CopyPolicy, GcKind, ImportOptions, Placement, Storage};
use plinth_core::Error;

fn opts() -> ImportOptions {
    ImportOptions::default()
}

#[test]
fn import_hardlinks_and_uses_the_documented_layout() {
    let s = Scratch::new();
    // Larger than the 4 MiB read buffer so the streaming loop runs more than once.
    let data = bytes(9 * 1024 * 1024 + 13, 1);
    let src = s.write_src("model.gguf", &data);
    let mut cas = Cas::open(s.store()).unwrap();

    let out = cas.import(&src, &opts()).unwrap();

    let hash = hash_of(&data);
    assert_eq!(out.hash, hash);
    assert_eq!(out.size, data.len() as u64);
    assert_eq!(out.placement, Placement::Hardlinked);
    assert!(out.warnings.is_empty());
    assert_eq!(out.blob, s.store().join("sha256").join(&hash[..2]).join(&hash));
    // A hardlink: both names are the same file, so no extra bytes were written.
    assert!(same_file(&src, &out.blob));
    assert_eq!(fs::read(&src).unwrap(), data, "original must be untouched");

    let entry = cas.entry(&hash).unwrap();
    assert_eq!(entry.size, data.len() as u64);
    assert_eq!(entry.storage, Storage::Hardlink);
    assert!(entry.manifests.is_empty());
    // Staging area is clean after a successful import.
    assert_eq!(fs::read_dir(s.store().join("tmp")).unwrap().count(), 0);
}

#[test]
fn index_survives_reopen_and_is_written_atomically() {
    let s = Scratch::new();
    let src = s.write_src("a.bin", b"hello");
    let hash = {
        let mut cas = Cas::open(s.store()).unwrap();
        cas.import(&src, &opts()).unwrap().hash
    };
    let cas = Cas::open(s.store()).unwrap();
    assert!(cas.has_blob(&hash, 5));
    assert!(!s.store().join("index.json.tmp").exists());
    let text = fs::read_to_string(s.store().join("index.json")).unwrap();
    assert!(text.contains(&hash));
}

#[test]
fn importing_the_same_bytes_twice_stores_one_blob() {
    let s = Scratch::new();
    let a = s.write_src("a.bin", b"same bytes");
    let b = s.write_src("sub/b.bin", b"same bytes");
    let mut cas = Cas::open(s.store()).unwrap();
    let first = cas.import(&a, &opts()).unwrap();
    let second = cas.import(&b, &opts()).unwrap();
    assert_eq!(first.hash, second.hash);
    assert_eq!(first.placement, Placement::Hardlinked);
    assert_eq!(second.placement, Placement::AlreadyPresent);
    assert_eq!(cas.index().blobs.len(), 1);
    assert!(same_file(&a, &first.blob));
    assert!(!same_file(&b, &first.blob), "the second file was not stored again");
}

#[test]
fn empty_file_and_directory_inputs() {
    let s = Scratch::new();
    let empty = s.write_src("empty", b"");
    let mut cas = Cas::open(s.store()).unwrap();
    let out = cas.import(&empty, &opts()).unwrap();
    assert_eq!(out.hash, "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    assert_eq!(out.size, 0);

    let dir = s.src("a_dir");
    fs::create_dir_all(&dir).unwrap();
    assert!(matches!(cas.import(&dir, &opts()), Err(Error::NotAFile { .. })));
    assert!(matches!(cas.import(&s.src("nope"), &opts()), Err(Error::Io { .. })));
}

#[test]
fn expected_hash_mismatch_stores_nothing() {
    let s = Scratch::new();
    let src = s.write_src("a.bin", b"payload");
    let mut cas = Cas::open(s.store()).unwrap();
    let wrong = "0".repeat(64);
    let err = cas
        .import(&src, &ImportOptions { expect_sha256: Some(wrong.clone()), ..opts() })
        .unwrap_err();
    assert!(matches!(err, Error::HashMismatch { ref expected, .. } if *expected == wrong));
    assert!(cas.index().blobs.is_empty());
    assert_eq!(fs::read_dir(s.store().join("tmp")).unwrap().count(), 0, "staging link removed");
    assert_eq!(fs::read(&src).unwrap(), b"payload");

    let right = hash_of(b"payload");
    let out = cas
        .import(&src, &ImportOptions { expect_sha256: Some(right.clone()), ..opts() })
        .unwrap();
    assert_eq!(out.hash, right);
}

#[test]
fn hardlink_failure_without_copy_permission_fails_and_stores_nothing() {
    let s = Scratch::new();
    let src = s.write_src("a.bin", b"payload");
    let mut cas = Cas::open_with_linker(s.store(), Box::new(CrossVolumeLinker)).unwrap();
    let err = cas.import(&src, &opts()).unwrap_err();
    match err {
        Error::LinkFailed { cross_volume, ref reason, .. } => {
            assert!(cross_volume);
            assert!(reason.contains("different volume"), "{reason}");
        }
        other => panic!("expected LinkFailed, got {other:?}"),
    }
    assert!(cas.index().blobs.is_empty());
    assert_eq!(fs::read_dir(s.store().join("tmp")).unwrap().count(), 0);
}

#[test]
fn hardlink_failure_falls_back_to_copy_with_a_warning() {
    let s = Scratch::new();
    let data = bytes(5 * 1024 * 1024, 2);
    let src = s.write_src("a.bin", &data);
    let mut cas = Cas::open_with_linker(s.store(), Box::new(CrossVolumeLinker)).unwrap();
    let out = cas
        .import(&src, &ImportOptions { copy: CopyPolicy::allow(), ..opts() })
        .unwrap();
    assert_eq!(out.placement, Placement::Copied);
    assert_eq!(out.hash, hash_of(&data));
    assert_eq!(out.warnings.len(), 1);
    assert!(out.warnings[0].contains("extra disk space"), "{:?}", out.warnings);
    assert!(!same_file(&src, &out.blob), "a copy is an independent file");
    assert_eq!(fs::read(&out.blob).unwrap(), data);
    assert_eq!(cas.entry(&out.hash).unwrap().storage, Storage::Copy);
    assert_eq!(fs::read_dir(s.store().join("tmp")).unwrap().count(), 0);
}

#[test]
fn copy_fallback_also_covers_non_volume_link_failures() {
    let s = Scratch::new();
    let src = s.write_src("a.bin", b"x");
    let mut cas = Cas::open_with_linker(s.store(), Box::new(UnsupportedLinker)).unwrap();
    let err = cas.import(&src, &opts()).unwrap_err();
    assert!(matches!(err, Error::LinkFailed { cross_volume: false, .. }));
    let out = cas
        .import(&src, &ImportOptions { copy: CopyPolicy::allow(), ..opts() })
        .unwrap();
    assert_eq!(out.placement, Placement::Copied);
}

#[test]
fn copy_fallback_refuses_when_space_is_short() {
    let s = Scratch::new();
    let src = s.write_src("a.bin", b"payload");
    let mut cas = Cas::open_with_linker(s.store(), Box::new(CrossVolumeLinker)).unwrap();
    let copy = CopyPolicy { allow: true, reserve_bytes: u64::MAX / 2 };
    let err = cas.import(&src, &ImportOptions { copy, ..opts() }).unwrap_err();
    assert!(matches!(err, Error::InsufficientSpace { .. }), "{err:?}");
    assert!(cas.index().blobs.is_empty());
}

#[test]
fn materialize_hardlinks_into_an_engine_directory() {
    let s = Scratch::new();
    let data = bytes(100_000, 3);
    let src = s.write_src("shard.gguf", &data);
    let mut cas = Cas::open(s.store()).unwrap();
    let hash = cas.import(&src, &opts()).unwrap().hash;

    let dest = s.engine("models/UD-Q4/shard.gguf");
    let out = cas.materialize(&hash, &dest, CopyPolicy::forbid()).unwrap();
    assert_eq!(out.placement, Placement::Hardlinked);
    assert!(same_file(&dest, &cas.blob_path(&hash).unwrap()));
    assert_eq!(fs::read(&dest).unwrap(), data);

    // Idempotent: asking again for the same link is fine.
    let again = cas.materialize(&hash, &dest, CopyPolicy::forbid()).unwrap();
    assert_eq!(again.placement, Placement::AlreadyPresent);
}

#[test]
fn materialize_never_overwrites_another_file() {
    let s = Scratch::new();
    let src = s.write_src("a.bin", b"blob");
    let mut cas = Cas::open(s.store()).unwrap();
    let hash = cas.import(&src, &opts()).unwrap().hash;

    let dest = s.engine("a.bin");
    fs::create_dir_all(dest.parent().unwrap()).unwrap();
    fs::write(&dest, b"user data").unwrap();
    let err = cas.materialize(&hash, &dest, CopyPolicy::allow()).unwrap_err();
    assert!(matches!(err, Error::DestinationExists { .. }));
    assert_eq!(fs::read(&dest).unwrap(), b"user data");
}

#[test]
fn materialize_copy_fallback_warns_and_unknown_blobs_fail() {
    let s = Scratch::new();
    let data = bytes(70_000, 4);
    let src = s.write_src("a.bin", &data);
    let hash = {
        let mut cas = Cas::open(s.store()).unwrap();
        cas.import(&src, &opts()).unwrap().hash
    };
    let cas = Cas::open_with_linker(s.store(), Box::new(CrossVolumeLinker)).unwrap();

    let dest = s.engine("copy/a.bin");
    let err = cas.materialize(&hash, &dest, CopyPolicy::forbid()).unwrap_err();
    assert!(matches!(err, Error::LinkFailed { cross_volume: true, .. }));
    assert!(!dest.exists());

    let out = cas.materialize(&hash, &dest, CopyPolicy::allow()).unwrap();
    assert_eq!(out.placement, Placement::Copied);
    assert!(out.warnings[0].contains("extra disk space"));
    assert_eq!(fs::read(&dest).unwrap(), data);
    assert!(!same_file(&dest, &cas.blob_path(&hash).unwrap()));
    assert!(!dest.with_file_name("a.bin.plinth-partial").exists());

    let unknown = "ab".repeat(32);
    assert!(matches!(
        cas.materialize(&unknown, &s.engine("x"), CopyPolicy::allow()),
        Err(Error::BlobMissing { .. })
    ));
    assert!(matches!(
        cas.materialize("../../etc/passwd", &s.engine("x"), CopyPolicy::allow()),
        Err(Error::InvalidHash(_))
    ));
}

#[test]
fn materialize_copy_does_not_propagate_a_corrupt_blob() {
    let s = Scratch::new();
    let src = s.write_src("a.bin", b"0123456789");
    // Import by copy so the blob is independent of the source.
    let mut cas = Cas::open_with_linker(s.store(), Box::new(CrossVolumeLinker)).unwrap();
    let hash = cas
        .import(&src, &ImportOptions { copy: CopyPolicy::allow(), ..opts() })
        .unwrap()
        .hash;
    // Same length, different content: only hashing can notice.
    fs::write(cas.blob_path(&hash).unwrap(), b"0123456780").unwrap();

    let dest = s.engine("a.bin");
    let err = cas.materialize(&hash, &dest, CopyPolicy::allow()).unwrap_err();
    assert!(matches!(err, Error::CorruptBlob { .. }), "{err:?}");
    assert!(!dest.exists());
    assert!(!dest.with_file_name("a.bin.plinth-partial").exists());
}

#[test]
fn corrupt_blobs_are_detected() {
    let s = Scratch::new();
    let mut cas = Cas::open_with_linker(s.store(), Box::new(CrossVolumeLinker)).unwrap();
    let copy = ImportOptions { copy: CopyPolicy::allow(), ..opts() };
    let flipped = cas.import(&s.write_src("flip", b"aaaaaaaa"), &copy).unwrap().hash;
    let truncated = cas.import(&s.write_src("trunc", b"bbbbbbbb"), &copy).unwrap().hash;
    let missing = cas.import(&s.write_src("gone", b"cccccccc"), &copy).unwrap().hash;
    let good = cas.import(&s.write_src("good", b"dddddddd"), &copy).unwrap().hash;

    fs::write(cas.blob_path(&flipped).unwrap(), b"aaaaaaab").unwrap();
    fs::write(cas.blob_path(&truncated).unwrap(), b"bbbb").unwrap();
    fs::remove_file(cas.blob_path(&missing).unwrap()).unwrap();

    assert!(cas.verify_blob(&good).is_ok());
    assert!(matches!(cas.verify_blob(&flipped), Err(Error::CorruptBlob { .. })));
    assert!(matches!(cas.verify_blob(&truncated), Err(Error::CorruptBlob { .. })));
    assert!(matches!(cas.verify_blob(&missing), Err(Error::BlobMissing { .. })));

    let report = cas.verify_all();
    assert_eq!(report.checked, 4);
    let mut bad: Vec<_> = report.problems.iter().map(|p| p.hash.clone()).collect();
    bad.sort();
    let mut expect = vec![flipped.clone(), truncated.clone(), missing.clone()];
    expect.sort();
    assert_eq!(bad, expect);
    // has_blob is a cheap size check: it catches truncation and deletion, not a same-size flip.
    assert!(cas.has_blob(&good, 8));
    assert!(cas.has_blob(&flipped, 8));
    assert!(!cas.has_blob(&truncated, 8));
    assert!(!cas.has_blob(&missing, 8));
}
#[test]
fn editing_the_original_in_place_is_detected_for_hardlinked_blobs() {
    // A hardlink shares its bytes with the original. If something rewrites the original in
    // place, the blob changes with it. verify must notice.
    let s = Scratch::new();
    let src = s.write_src("a.bin", b"original bytes");
    let mut cas = Cas::open(s.store()).unwrap();
    let hash = cas.import(&src, &opts()).unwrap().hash;
    assert!(cas.verify_blob(&hash).is_ok());
    fs::write(&src, b"tampered bytes").unwrap();
    assert!(matches!(cas.verify_blob(&hash), Err(Error::CorruptBlob { .. })));
}

#[test]
fn damaged_index_is_an_error_and_is_not_overwritten() {
    let s = Scratch::new();
    drop(Cas::open(s.store()).unwrap());
    fs::write(s.store().join("index.json"), b"{ not json").unwrap();
    assert!(matches!(Cas::open(s.store()), Err(Error::BadIndex { .. })));
    assert_eq!(fs::read(s.store().join("index.json")).unwrap(), b"{ not json");

    fs::write(s.store().join("index.json"), br#"{"version":99,"blobs":{}}"#).unwrap();
    assert!(matches!(Cas::open(s.store()), Err(Error::BadIndex { .. })));
}

#[test]
fn gc_lists_first_and_deletes_only_with_the_flag() {
    let s = Scratch::new();
    let keep_src = s.write_src("keep.bin", b"keep me");
    let drop_src = s.write_src("drop.bin", b"drop me");
    let mut cas = Cas::open(s.store()).unwrap();
    let keep = cas
        .import(&keep_src, &ImportOptions { manifest: Some("m1".into()), ..opts() })
        .unwrap();
    let dropped = cas.import(&drop_src, &opts()).unwrap();

    let dry = cas.gc(false).unwrap();
    assert!(!dry.deleted);
    assert_eq!(dry.items.len(), 1);
    assert_eq!(dry.items[0].kind, GcKind::Unreferenced);
    assert_eq!(dry.items[0].hash.as_deref(), Some(dropped.hash.as_str()));
    assert_eq!(dry.bytes, 7);
    assert!(dropped.blob.exists(), "dry run must not delete");

    let real = cas.gc(true).unwrap();
    assert!(real.deleted);
    assert!(!dropped.blob.exists());
    assert!(!dropped.blob.parent().unwrap().exists(), "empty shard directory removed");
    assert!(keep.blob.exists());
    assert!(cas.entry(&dropped.hash).is_none());
    // Deleting the blob's name does not touch the original file it was linked from.
    assert_eq!(fs::read(&drop_src).unwrap(), b"drop me");
    assert_eq!(fs::read(&keep_src).unwrap(), b"keep me");

    // And after a reopen the index agrees.
    let cas = Cas::open(s.store()).unwrap();
    assert_eq!(cas.index().blobs.len(), 1);
}

#[test]
fn gc_reports_untracked_blobs_and_staging_leftovers() {
    let s = Scratch::new();
    let src = s.write_src("a.bin", b"tracked");
    let mut cas = Cas::open(s.store()).unwrap();
    let tracked = cas
        .import(&src, &ImportOptions { manifest: Some("m".into()), ..opts() })
        .unwrap();

    // A blob file the index does not know, and an interrupted import.
    let h = "ab".repeat(32);
    let untracked = s.store().join("sha256").join("ab").join(&h);
    fs::create_dir_all(untracked.parent().unwrap()).unwrap();
    fs::write(&untracked, b"stray").unwrap();
    let leftover = s.store().join("tmp").join("import-1-1");
    fs::write(&leftover, b"half").unwrap();
    // A file that does not look like a blob is left alone.
    let foreign = s.store().join("sha256").join("ab").join("notes.txt");
    fs::write(&foreign, b"keep").unwrap();

    let report = cas.gc(false).unwrap();
    let kinds: Vec<_> = report.items.iter().map(|i| i.kind).collect();
    assert_eq!(report.items.len(), 2, "{kinds:?}");
    assert!(kinds.contains(&GcKind::Untracked));
    assert!(kinds.contains(&GcKind::TmpLeftover));
    assert!(untracked.exists() && leftover.exists());

    cas.gc(true).unwrap();
    assert!(!untracked.exists() && !leftover.exists());
    assert!(foreign.exists());
    assert!(tracked.blob.exists());
}

#[test]
fn manifest_references_protect_blobs_until_removed() {
    let s = Scratch::new();
    let src = s.write_src("a.bin", b"shared companion");
    let mut cas = Cas::open(s.store()).unwrap();
    let hash = cas.import(&src, &opts()).unwrap().hash;

    cas.add_refs("variant-a", [hash.as_str()]).unwrap();
    cas.add_refs("variant-b", [hash.as_str()]).unwrap();
    assert!(cas.gc(false).unwrap().items.is_empty());

    assert_eq!(cas.remove_manifest("variant-a").unwrap(), 1);
    assert!(cas.gc(false).unwrap().items.is_empty(), "variant-b still needs it");
    cas.remove_manifest("variant-b").unwrap();
    assert_eq!(cas.gc(false).unwrap().items.len(), 1);

    assert!(matches!(
        cas.add_refs("x", ["cd".repeat(32).as_str()]),
        Err(Error::BlobMissing { .. })
    ));
}

#[test]
fn blob_path_cannot_escape_the_store() {
    let s = Scratch::new();
    let cas = Cas::open(s.store()).unwrap();
    for bad in ["", "..", "../x", &"A".repeat(64), &"a".repeat(63), "a/b"] {
        assert!(matches!(cas.blob_path(bad), Err(Error::InvalidHash(_))), "{bad}");
    }
}

