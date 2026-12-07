mod common;

use std::fs;

use common::*;
use plinth_core::cas::{Cas, ImportOptions};
use plinth_core::manifest::{ManifestFile, Role, Variant, VariantTag};
use plinth_core::Error;

fn mf(path: &str, role: Role, data: &[u8], shared: bool) -> ManifestFile {
    ManifestFile {
        path: path.into(),
        role,
        size: data.len() as u64,
        sha256: hash_of(data),
        shared,
    }
}

fn variant(id: &str, tag: VariantTag, files: Vec<ManifestFile>) -> Variant {
    Variant {
        schema: 1,
        id: id.into(),
        family: "demo".into(),
        variant: tag,
        name: "Q4".into(),
        engines: vec!["llama".into(), "strata".into()],
        files,
    }
}

struct Fixture {
    s: Scratch,
    shard1: Vec<u8>,
    shard2: Vec<u8>,
    tok: Vec<u8>,
}

fn fixture() -> Fixture {
    Fixture {
        s: Scratch::new(),
        shard1: bytes(3000, 10),
        shard2: bytes(5000, 11),
        tok: bytes(700, 12),
    }
}

impl Fixture {
    fn official(&self) -> Variant {
        variant(
            "demo/official/q4",
            VariantTag::Official,
            vec![
                mf("q4-00001-of-00002.gguf", Role::Weights, &self.shard1, false),
                mf("q4-00002-of-00002.gguf", Role::Ple, &self.shard2, true),
                mf("tokenizer/tokenizer.json", Role::Tokenizer, &self.tok, true),
            ],
        )
    }
    /// Same variant with a different shard 1.
    fn abliterated(&self) -> Variant {
        let fake_shard1 = bytes(3500, 99);
        variant(
            "demo/abliterated/q4",
            VariantTag::Abliterated,
            vec![
                mf("q4-00001-of-00002.gguf", Role::Weights, &fake_shard1, false),
                mf("q4-00002-of-00002.gguf", Role::Ple, &self.shard2, true),
                mf("tokenizer/tokenizer.json", Role::Tokenizer, &self.tok, true),
            ],
        )
    }
    fn import_official(&self, cas: &mut Cas) {
        for (name, data) in [("s1", &self.shard1), ("s2", &self.shard2), ("tok", &self.tok)] {
            let p = self.s.write_src(name, data);
            cas.import(&p, &ImportOptions::default()).unwrap();
        }
    }
}

#[test]
fn empty_store_must_fetch_everything() {
    let f = fixture();
    let cas = Cas::open(f.s.store()).unwrap();
    let plan = f.official().plan(&cas).unwrap();
    assert!(plan.present.is_empty());
    assert_eq!(plan.to_fetch.len(), 3);
    assert_eq!(plan.bytes_to_fetch, 3000 + 5000 + 700);
    assert_eq!(plan.bytes_saved, 0);
    assert_eq!(plan.bytes_total, 8700);
}

#[test]
fn full_store_fetches_nothing() {
    let f = fixture();
    let mut cas = Cas::open(f.s.store()).unwrap();
    f.import_official(&mut cas);
    let plan = f.official().plan(&cas).unwrap();
    assert!(plan.to_fetch.is_empty());
    assert_eq!(plan.bytes_to_fetch, 0);
    assert_eq!(plan.bytes_saved, 8700);
}

#[test]
fn changing_only_shard_one_fetches_only_shard_one() {
    let f = fixture();
    let mut cas = Cas::open(f.s.store()).unwrap();
    f.import_official(&mut cas);

    let plan = f.abliterated().plan(&cas).unwrap();
    assert_eq!(plan.to_fetch.len(), 1);
    assert_eq!(plan.to_fetch[0].path, "q4-00001-of-00002.gguf");
    assert_eq!(plan.to_fetch[0].role, Role::Weights);
    assert_eq!(plan.bytes_to_fetch, 3500);
    assert_eq!(plan.present.len(), 2);
    assert_eq!(plan.bytes_saved, 5000 + 700);
    assert_eq!(plan.bytes_total, 3500 + 5000 + 700);
}

#[test]
fn a_hash_listed_twice_counts_once() {
    let f = fixture();
    let cas = Cas::open(f.s.store()).unwrap();
    let v = variant(
        "demo/dup",
        VariantTag::Custom,
        vec![
            mf("a.bin", Role::Other, &f.tok, false),
            mf("copy-of-a.bin", Role::Other, &f.tok, false),
        ],
    );
    let plan = v.plan(&cas).unwrap();
    assert_eq!(plan.to_fetch.len(), 2);
    assert_eq!(plan.bytes_to_fetch, 700);
    assert_eq!(plan.bytes_total, 700);
}

#[test]
fn a_blob_deleted_behind_the_stores_back_is_planned_for_fetch() {
    let f = fixture();
    let mut cas = Cas::open(f.s.store()).unwrap();
    f.import_official(&mut cas);
    let v = f.official();
    fs::remove_file(cas.blob_path(&v.files[1].sha256).unwrap()).unwrap();
    let plan = v.plan(&cas).unwrap();
    assert_eq!(plan.to_fetch.len(), 1);
    assert_eq!(plan.to_fetch[0].path, "q4-00002-of-00002.gguf");
}

#[test]
fn a_manifest_size_that_contradicts_the_store_is_an_error() {
    let f = fixture();
    let mut cas = Cas::open(f.s.store()).unwrap();
    f.import_official(&mut cas);
    let mut v = f.official();
    v.files[0].size += 1;
    assert!(matches!(v.plan(&cas), Err(Error::SizeConflict { .. })));
}

#[test]
fn invalid_manifests_do_not_plan() {
    let f = fixture();
    let cas = Cas::open(f.s.store()).unwrap();
    let mut v = f.official();
    v.files[0].path = "../escape".into();
    assert!(matches!(v.plan(&cas), Err(Error::InvalidManifest(_))));
}

#[test]
fn registering_a_variant_keeps_its_blobs_through_gc() {
    let f = fixture();
    let mut cas = Cas::open(f.s.store()).unwrap();
    f.import_official(&mut cas);
    let official = f.official();
    official.register(&mut cas).unwrap();
    assert!(cas.gc(false).unwrap().items.is_empty());

    // Dropping the variant releases the blobs that nothing else references.
    cas.remove_manifest(&official.id).unwrap();
    assert_eq!(cas.gc(false).unwrap().items.len(), 3);
}

#[test]
fn shared_companions_stay_protected_while_either_variant_is_registered() {
    let f = fixture();
    let mut cas = Cas::open(f.s.store()).unwrap();
    f.import_official(&mut cas);
    // Import the second variant's own shard 1 as well.
    let fake = bytes(3500, 99);
    cas.import(&f.s.write_src("s1b", &fake), &ImportOptions::default()).unwrap();

    let a = f.official();
    let b = f.abliterated();
    a.register(&mut cas).unwrap();
    b.register(&mut cas).unwrap();
    cas.remove_manifest(&a.id).unwrap();

    let report = cas.gc(false).unwrap();
    let listed: Vec<_> = report.items.iter().filter_map(|i| i.hash.clone()).collect();
    // Only the official shard 1 is unreferenced. The PLE shard and tokenizer are still used by b.
    assert_eq!(listed, vec![a.files[0].sha256.clone()]);
}

#[test]
fn manifest_json_round_trips_through_a_file() {
    let f = fixture();
    let v = f.abliterated();
    let p = f.s.tmp.path().join("plinth.manifest.json");
    v.save(&p).unwrap();
    assert_eq!(Variant::load(&p).unwrap(), v);
}

