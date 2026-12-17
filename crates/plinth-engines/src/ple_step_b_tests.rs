//! Item 429 step B: an alternate-name pure PLE table explicitly chosen may fill the missing last split piece,
//! only when the GGUF headers prove that the vanished piece holds nothing but the PLE table and the chosen file is
//! a compatible pure PLE table. These are synthetic headers; no engine runs and no real model or user data is touched.

use std::path::{Path, PathBuf};

use plinth_core::msg::{Code, HasCode};

use crate::adapter::SideInputs;
use crate::gguf::testutil::Builder;
use crate::library::Library;
use crate::modelmeta::{resolve_ple, ModelStore, ModelMeta};
use crate::types::EngineId;
use crate::error::Error;
use crate::qwen4::{self, PLE_TENSOR};
use crate::types::ModelFiles;

const NE0: u64 = 128;
const ROWS: u64 = 32;
const Q8_0: u32 = 8;

fn table_bytes(ty: u32, ne0: u64, rows: u64) -> usize {
    let (_, block, bytes) = plinth_hub::gguf::ggml_type_info(ty).expect("a known ggml type");
    ((ne0 * rows + block - 1) / block * bytes) as usize
}

fn write(dir: &Path, name: &str, bytes: Vec<u8>) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let p = dir.join(name);
    std::fs::write(&p, bytes).unwrap();
    p
}

/// First shard of a 2-part qwen4exp model: one ordinary tensor, optional PLE head metadata, and the split counters
/// the proof needs. `total_tensors` is `split.tensors.count` (None leaves it out; `Some(2)` means the missing piece
/// holds one tensor).
fn main_shard(dir: &Path, total_tensors: Option<u32>, ple_meta: bool, split_no: u32, split_count: u32) -> PathBuf {
    let mut b = Builder::new()
        .str("general.architecture", "qwen4exp")
        .u32("qwen4exp.block_count", 41)
        .u32("split.no", split_no)
        .u32("split.count", split_count);
    if let Some(t) = total_tensors {
        b = b.u32("split.tensors.count", t);
    }
    if ple_meta {
        b = b
            .u32("qwen4exp.embedding_length", 2048)
            .u32("qwen4exp.embedding_length_per_layer_input", NE0 as u32)
            .u32_array("qwen4exp.ple.head_offsets", &[0, 10, 20])
            .u32_array("qwen4exp.ple.head_vocab_sizes", &[10, 10, 10]);
    }
    write(dir, "set-00001-of-00002.gguf", b.tensor("blk.0.attn_q.weight").build())
}

/// A pure PLE table with optional split keys, filling its data section exactly.
fn ple_table(dir: &Path, name: &str, ne0: u64, rows: u64, split: Option<(u32, u32, u32)>, fill: u8) -> PathBuf {
    let mut b = Builder::new();
    if let Some((no, count, tensors)) = split {
        b = b.u32("split.no", no).u32("split.count", count).u32("split.tensors.count", tensors);
    }
    let mut bytes = b
        .tensor_typed(PLE_TENSOR, &[ne0, rows], Q8_0, 0)
        .data(table_bytes(Q8_0, ne0, rows))
        .build();
    if let Some(last) = bytes.last_mut() {
        *last ^= fill;
    }
    write(dir, name, bytes)
}

fn fixture() -> (tempfile::TempDir, Library, String, PathBuf) {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let folder = lib.root().join("models/o/split/main");
    let main = main_shard(&folder, Some(2), true, 0, 2);
    let model_id = "o/split/main/set-00001-of-00002.gguf".to_string();
    (t, lib, model_id, main)
}

#[test]
fn a_missing_last_shard_saved_ple_is_validated_against_the_model_and_split_headers() {
    let (_t, lib, model_id, _main) = fixture();
    let shared = lib.root().join("models/o/shared/main");
    let good_id = "o/shared/main/ple-good.gguf";
    let good = ple_table(&shared, "ple-good.gguf", NE0, ROWS, Some((1, 2, 2)), 1);
    let store = ModelStore::new(&lib);
    // the positive choice is stored and read back as the file the user chose
    store.set_ple_gguf(&model_id, Some(good_id)).unwrap();
    let meta = store.get(&model_id).unwrap();
    assert_eq!(meta.ple_gguf.as_deref(), Some(good_id));
    let strata = SideInputs::for_engine(EngineId::Strata);
    assert_eq!(resolve_ple(&lib, &model_id, &meta, None, strata).unwrap(), Some(good.clone()));

    // a pure table-only file with the wrong row width is NOT compatible just because it holds the tensor name
    let wrong_shape_id = "o/shared/main/ple-wrong-shape.gguf";
    ple_table(&shared, "ple-wrong-shape.gguf", 64, ROWS, Some((1, 2, 2)), 1);
    let e = store.set_ple_gguf(&model_id, Some(wrong_shape_id)).unwrap_err();
    assert_eq!(e.code, "strata_no_ple_source", "{e:?}");
    // and on readback, a saved incompatible file is refused instead of passed to the engine
    let mut bad_meta = ModelMeta::default();
    bad_meta.ple_gguf = Some(wrong_shape_id.to_string());
    assert_eq!(resolve_ple(&lib, &model_id, &bad_meta, None, strata).unwrap_err().code, "strata_no_ple_source");

    // fewer rows than the model's PLE head table declares is incompatible too
    let short_id = "o/shared/main/ple-short.gguf";
    ple_table(&shared, "ple-short.gguf", NE0, 16, Some((1, 2, 2)), 1);
    assert_eq!(store.set_ple_gguf(&model_id, Some(short_id)).unwrap_err().code, "strata_no_ple_source");

    // split keys that contradict the model's split (a standalone 0/1/882 table) are not evidence for the missing last piece
    let conflicting_id = "o/shared/main/engram.gguf";
    ple_table(&shared, "engram.gguf", NE0, ROWS, Some((0, 1, 882)), 1);
    let e = store.set_ple_gguf(&model_id, Some(conflicting_id)).unwrap_err();
    assert_eq!(e.code, "shard_missing", "{e:?}");
    assert_eq!(e.params.get("ple_reason").and_then(|v| v.as_str()), Some("table_split"), "{e:?}");
}

#[test]
fn a_missing_last_shard_without_structural_proof_keeps_the_original_shard_refusal_and_says_why() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let shared = lib.root().join("models/o/shared/main");
    let good_id = "o/shared/main/ple-good.gguf";
    ple_table(&shared, "ple-good.gguf", NE0, ROWS, Some((1, 2, 2)), 1);
    let store = ModelStore::new(&lib);

    // no split.tensors.count: the header does not prove that one tensor is missing
    let folder = lib.root().join("models/o/nocount/main");
    main_shard(&folder, None, true, 0, 2);
    let id = "o/nocount/main/set-00001-of-00002.gguf";
    let e = store.set_ple_gguf(id, Some(good_id)).unwrap_err();
    assert_eq!(e.code, "shard_missing", "{e:?}");
    assert_eq!(e.params.get("ple_reason").and_then(|v| v.as_str()), Some("split_proof"), "{e:?}");

    // split.tensors.count says two tensors are missing, not one
    let folder = lib.root().join("models/o/count3/main");
    main_shard(&folder, Some(3), true, 0, 2);
    let id = "o/count3/main/set-00001-of-00002.gguf";
    let e = store.set_ple_gguf(id, Some(good_id)).unwrap_err();
    assert_eq!(e.code, "shard_missing", "{e:?}");
    assert_eq!(e.params.get("ple_reason").and_then(|v| v.as_str()), Some("split_proof"), "{e:?}");

    // the model says nothing about the PLE layout (no head offsets/vocab): compatibility cannot be proven
    let folder = lib.root().join("models/o/nometa/main");
    main_shard(&folder, Some(2), false, 0, 2);
    let id = "o/nometa/main/set-00001-of-00002.gguf";
    let e = store.set_ple_gguf(id, Some(good_id)).unwrap_err();
    assert_eq!(e.code, "shard_missing", "{e:?}");
    assert_eq!(e.params.get("ple_reason").and_then(|v| v.as_str()), Some("model_metadata"), "{e:?}");
}

use crate::adapter::{EngineAdapter, NoProgress, ProgressEvent};
use crate::hardware::HardwareFacts;
use crate::strata::StrataAdapter;
use crate::types::LaunchOptions;

struct Events(std::sync::Mutex<Vec<ProgressEvent>>);
impl crate::adapter::Progress for Events {
    fn event(&self, ev: ProgressEvent) {
        self.0.lock().unwrap().push(ev);
    }
}

#[test]
fn a_proven_missing_last_ple_piece_plans_prepares_and_launches_with_the_explicit_table() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    crate::qwen4_tests::strata_build(&lib, t.path());
    let model_dir = lib.root().join("models/o/split/main");
    let main = main_shard(&model_dir, Some(2), true, 0, 2);
    let ple_dir = lib.root().join("models/o/shared/main");
    let ple = ple_table(&ple_dir, "Alt-PLE.gguf", NE0, ROWS, Some((1, 2, 2)), 1);
    let ple_b = ple_table(&ple_dir, "Other-PLE.gguf", NE0, ROWS, Some((1, 2, 2)), 2);

    // strict opening still refuses; the explicit pairing opens with only the present shard and never adds the table to shards
    assert!(matches!(ModelFiles::from_gguf(&main), Err(Error::ShardMissing { .. })));
    let model = qwen4::open_gguf_with_ple(&main, Some(&ple)).unwrap();
    assert_eq!(model.shards, vec![main.clone()]);
    assert_eq!(model.name, "set");
    assert_eq!(qwen4::gguf_ple_source_with(&model, Some(&ple)).unwrap(), Some(ple.clone()));
    assert_eq!(qwen4::gguf_ple_source_with(&model, None).unwrap_err().coded().code, Code::StrataNoPleSource);
    let roles = |m: &ModelFiles| -> Vec<String> { qwen4::conversion_sources(&lib, m).into_iter().map(|s| s.role).collect() };
    assert_eq!(roles(&model), ["unhashed:shard-1"], "the conversion reads only the present shard; the PLE is not a weight shard");

    let strata = StrataAdapter::new(lib.clone());
    let opts = LaunchOptions { ple_gguf: Some(ple.clone()), ..Default::default() };
    let opts_b = LaunchOptions { ple_gguf: Some(ple_b.clone()), ..Default::default() };
    let preview = strata.plan(&model, &opts).unwrap();
    assert!(preview.steps.iter().any(|s| s.contains("--ple-gguf") && s.contains("Alt-PLE.gguf")), "{:?}", preview.steps);
    assert!(!preview.input_identity.as_ref().unwrap().hashed);
    let log = Events(Default::default());
    let approved = strata.resolve_inputs(preview.clone(), &log).unwrap();
    let tasks: Vec<String> = log.0.lock().unwrap().iter().map(|e| e.task.clone()).collect();
    assert!(tasks.iter().any(|t| t == "hash weights:shard-1") && tasks.iter().any(|t| t == "hash ple"), "{tasks:?}");
    let approved_id = approved.input_identity.clone().unwrap();
    assert!(approved_id.hashed && approved_id.approvable());
    assert_eq!(qwen4::conversion_sources(&lib, &model).into_iter().map(|s| s.role).collect::<Vec<_>>(), ["content:shard-1"]);
    assert_eq!(qwen4::conversion_files(&lib, &model).len(), 1, "only the present shard is a conversion source");
    // the chosen PLE table is an approval input, never a conversion input: reselecting B changes the approval identity
    // but not the derived conversion fingerprint.
    let plan_b = strata.plan(&model, &opts_b).unwrap();
    assert_eq!(plan_b.derived.as_ref().map(|d| &d.fingerprint), approved.derived.as_ref().map(|d| &d.fingerprint));
    let resolved_b = strata.resolve_inputs(plan_b, &NoProgress).unwrap();
    assert_ne!(resolved_b.input_identity, approved.input_identity);
    assert_eq!(qwen4::check_against_approved(&approved_id, &resolved_b).unwrap_err().coded().code, Code::PlanInputChanged);

    crate::qwen4_tests::stamp_strata_gguf(&lib, t.path(), &model);
    let prepared = strata.prepare(&approved, &NoProgress).unwrap();
    assert_eq!(prepared.artifacts.get("ple"), Some(&ple));
    let preset = strata.presets().remove(0);
    let spec = strata.launch_spec(&prepared, &preset, &HardwareFacts::default());
    assert_eq!(std::path::PathBuf::from(crate::qwen4_tests::value_after(&crate::qwen4_tests::run_args(&spec), "--ple-gguf")), ple);

    // replace the chosen table's bytes after approval: the old approval is refused
    let mut bytes = std::fs::read(&ple).unwrap();
    *bytes.last_mut().unwrap() ^= 0x55;
    std::fs::write(&ple, &bytes).unwrap();
    std::fs::File::options().write(true).open(&ple).unwrap().set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(30)).unwrap();
    assert_eq!(strata.prepare(&approved, &NoProgress).unwrap_err().coded().code, Code::PlanInputChanged);
    let fresh = strata.resolve_inputs(strata.plan(&model, &opts).unwrap(), &NoProgress).unwrap();
    assert_eq!(qwen4::check_against_approved(&approved_id, &fresh).unwrap_err().coded().code, Code::PlanInputChanged);

    // conflicting split metadata on the chosen table keeps the original missing-shard refusal with its reason
    let other = ple_table(&ple_dir, "engram.gguf", NE0, ROWS, Some((0, 1, 882)), 3);
    match qwen4::open_gguf_with_ple(&main, Some(&other)).unwrap_err() {
        Error::Refused { code, params, .. } => {
            assert_eq!(code, Code::ShardMissing);
            assert_eq!(params.get("ple_reason").and_then(|v| v.as_str()), Some("table_split"), "{params:?}");
        }
        e => panic!("expected the preserved missing-shard refusal, got {e:?}"),
    }
    // and a wrong-shape pure table is refused with the existing PLE code
    let wrong = ple_table(&ple_dir, "wrong.gguf", 64, ROWS, Some((1, 2, 2)), 4);
    assert_eq!(qwen4::open_gguf_with_ple(&main, Some(&wrong)).unwrap_err().coded().code, Code::StrataNoPleSource);
    // no explicit table: strict refusal is untouched
    assert!(matches!(qwen4::open_gguf_with_ple(&main, None), Err(Error::ShardMissing { .. })));
}

#[test]
fn an_external_ple_without_split_keys_is_still_only_paired_when_model_headers_prove_the_missing_piece_is_ple() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join("model");
    let main = main_shard(&dir, Some(2), true, 0, 2);
    // a standalone table (0/1/882 split keys are NOT neutral; no split keys at all is a pure standalone table)
    let standalone = ple_table(&t.path().join("shared"), "standalone.gguf", NE0, ROWS, None, 1);
    let model = qwen4::open_gguf_with_ple(&main, Some(&standalone)).unwrap();
    assert_eq!(qwen4::gguf_ple_source_with(&model, Some(&standalone)).unwrap(), Some(standalone));
    // a model header without any PLE geometry cannot prove compatibility even with a standalone table
    let bad = main_shard(&t.path().join("no-dim"), Some(2), false, 0, 2);
    let standalone2 = ple_table(&t.path().join("shared"), "standalone2.gguf", NE0, ROWS, None, 2);
    let e = qwen4::open_gguf_with_ple(&bad, Some(&standalone2)).unwrap_err();
    assert_eq!(e.coded().code, Code::ShardMissing, "{e}");
    assert_eq!(e.coded().params.get("ple_reason").and_then(|v| v.as_str()), Some("model_metadata"), "{:?}", e.coded().params);
}


struct Stop;
impl crate::adapter::Progress for Stop {
    fn event(&self, _: ProgressEvent) {}
    fn cancelled(&self) -> bool { true }
}

#[test]
fn cancelling_the_plan_read_leaves_no_digest_and_writes_nothing() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    crate::qwen4_tests::strata_build(&lib, t.path());
    let main = main_shard(&lib.root().join("models/o/split/main"), Some(2), true, 0, 2);
    let ple = ple_table(&lib.root().join("models/o/shared/main"), "Alt-PLE.gguf", NE0, ROWS, Some((1, 2, 2)), 1);
    let model = qwen4::open_gguf_with_ple(&main, Some(&ple)).unwrap();
    let strata = StrataAdapter::new(lib.clone());
    let opts = LaunchOptions { ple_gguf: Some(ple.clone()), ..Default::default() };
    let preview = strata.plan(&model, &opts).unwrap();
    assert!(matches!(strata.resolve_inputs(preview, &Stop), Err(Error::Cancelled)));
    assert_eq!(crate::model_digest::known(&lib, &main), None, "cancelled read records no digest for the model");
    assert_eq!(crate::model_digest::known(&lib, &ple), None, "cancelled read records no digest for the chosen PLE");
    assert!(!lib.root().join("derived").exists(), "cancellation creates no derived folder or conversion output");
}

#[test]
fn the_desktop_picker_path_maps_to_a_library_id_without_copying_or_moving_anything() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let ple = ple_table(&lib.root().join("models/o/shared/main"), "Alt-PLE.gguf", NE0, ROWS, Some((1, 2, 2)), 1);
    assert_eq!(crate::modelmeta::ple_setting_file_id(&lib, ple.to_string_lossy().as_ref()).unwrap(), "o/shared/main/Alt-PLE.gguf");
    // an existing library id passes through
    assert_eq!(crate::modelmeta::ple_setting_file_id(&lib, "o/shared/main/Alt-PLE.gguf").unwrap(), "o/shared/main/Alt-PLE.gguf");
    // a file outside the library is refused with its path and library root; it stays where it is and nothing is copied in
    let outside_dir = t.path().join("outside");
    let outside = ple_table(&outside_dir, "Outside-PLE.gguf", NE0, ROWS, Some((1, 2, 2)), 2);
    let before: Vec<String> = walk(&lib.root().join("models"));
    let e = crate::modelmeta::ple_setting_file_id(&lib, outside.to_string_lossy().as_ref()).unwrap_err();
    assert_eq!(e.code, "strata_ple_outside_library", "{e:?}");
    assert_eq!(e.params.get("file").and_then(|v| v.as_str()), Some(outside.to_string_lossy().as_ref()));
    assert!(outside.is_file(), "the outside file was not moved or removed");
    assert_eq!(before, walk(&lib.root().join("models")), "nothing was copied into the library");
}

fn walk(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            out.push(p.to_string_lossy().into_owned());
            if p.is_dir() {
                out.extend(walk(&p));
            }
        }
    }
    out.sort();
    out
}

fn shard_with_builtin_ple(dir: &Path, total_tensors: u32, ple_meta: bool) -> PathBuf {
    let mut b = Builder::new()
        .str("general.architecture", if ple_meta { "qwen4exp" } else { "llama" })
        .u32("split.no", 0)
        .u32("split.count", 2)
        .u32("split.tensors.count", total_tensors)
        .tensor_typed("blk.0.attn_q.weight", &[4, 4], 0, 0)
        .tensor_typed(PLE_TENSOR, &[NE0, ROWS], Q8_0, 0);
    if ple_meta {
        b = b
            .u32("qwen4exp.block_count", 41)
            .u32("qwen4exp.embedding_length", 2048)
            .u32("qwen4exp.embedding_length_per_layer_input", NE0 as u32)
            .u32_array("qwen4exp.ple.head_offsets", &[0, 10, 20])
            .u32_array("qwen4exp.ple.head_vocab_sizes", &[10, 10, 10]);
    }
    write(dir, "set-00001-of-00002.gguf", b.build())
}

fn plain_split_shard(dir: &Path, arch: &str) -> PathBuf {
    let mut b = Builder::new()
        .str("general.architecture", arch)
        .u32("split.no", 0)
        .u32("split.count", 2)
        .u32("split.tensors.count", 2)
        .tensor("blk.0.attn_q.weight");
    if arch == "qwen4exp" {
        b = b.u32("qwen4exp.block_count", 41);
    }
    write(dir, "set-00001-of-00002.gguf", b.build())
}

#[test]
fn a_normal_missing_shard_or_a_missing_ordinary_weight_cannot_be_passed_off_as_the_ple_table() {
    let t = tempfile::tempdir().unwrap();
    let shared = t.path().join("shared");
    let chosen = ple_table(&shared, "Alt-PLE.gguf", NE0, ROWS, Some((1, 2, 2)), 1);

    // A normal split model that does not declare the Qwen4 PLE layout cannot be paired, even when the chosen file is
    // a structurally valid pure table and the tensor counts would fit one missing piece.
    let plain = plain_split_shard(&t.path().join("plain"), "llama");
    let e = qwen4::open_gguf_with_ple(&plain, Some(&chosen)).unwrap_err();
    assert_eq!(e.coded().code, Code::ShardMissing, "{e}");
    assert_eq!(e.coded().params.get("ple_reason").and_then(|v| v.as_str()), Some("model_metadata"), "{:?}", e.coded().params);
    assert!(matches!(ModelFiles::from_gguf(&plain), Err(Error::ShardMissing { .. })), "the strict opener keeps the ordinary refusal");

    // The present shard already holds the model's PLE table; the missing last piece holds exactly one ordinary weight.
    // The chosen pure table matches the split counters and shape, but it must not masquerade as that missing piece.
    let present_ple = shard_with_builtin_ple(&t.path().join("present-ple"), 3, true);
    let chosen3 = ple_table(&shared, "Alt-PLE-3.gguf", NE0, ROWS, Some((1, 2, 3)), 2);
    let e = qwen4::open_gguf_with_ple(&present_ple, Some(&chosen3)).unwrap_err();
    assert_eq!(e.coded().code, Code::ShardMissing, "{e}");
    assert_eq!(e.coded().params.get("ple_reason").and_then(|v| v.as_str()), Some("present_ple"), "{:?}", e.coded().params);
    assert!(matches!(ModelFiles::from_gguf(&present_ple), Err(Error::ShardMissing { .. })));

    // Same ordinary-weight layout on a model without Qwen4 PLE metadata: a present PLE tensor is still recognised and
    // refuses before the model header is even considered.
    let no_meta = shard_with_builtin_ple(&t.path().join("no-meta"), 3, false);
    let e = qwen4::open_gguf_with_ple(&no_meta, Some(&chosen3)).unwrap_err();
    assert_eq!(e.coded().code, Code::ShardMissing, "{e}");
    assert_eq!(e.coded().params.get("ple_reason").and_then(|v| v.as_str()), Some("present_ple"), "{:?}", e.coded().params);
}

#[test]
fn a_zero_width_denominator_in_the_header_is_insufficient_proof_not_a_panic() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let main = {
        let mut b = Builder::new()
            .str("general.architecture", "qwen4exp")
            .u32("qwen4exp.block_count", 41)
            .u32("qwen4exp.embedding_length", 2048)
            .u32("qwen4exp.ple.ngram_size", 1)
            .u32("qwen4exp.ple.heads_per_ngram", 1)
            .u32_array("qwen4exp.ple.head_offsets", &[0, 10, 20])
            .u32_array("qwen4exp.ple.head_vocab_sizes", &[10, 10, 10])
            .u32("split.no", 0)
            .u32("split.count", 2)
            .u32("split.tensors.count", 2)
            .tensor("blk.0.attn_q.weight");
        let folder = lib.root().join("models/o/zero/main");
        write(&folder, "set-00001-of-00002.gguf", b.build())
    };
    let chosen = ple_table(&lib.root().join("models/o/shared/main"), "ple.gguf", NE0, ROWS, Some((1, 2, 2)), 1);
    let e = qwen4::open_gguf_with_ple(&main, Some(&chosen)).unwrap_err();
    assert_eq!(e.coded().code, Code::ShardMissing, "{e}");
    assert_eq!(e.coded().params.get("ple_reason").and_then(|v| v.as_str()), Some("model_metadata"), "{:?}", e.coded().params);
}


fn split_model_piece(dir: &Path, name: &str, split: (u32, u32, u32), tensor: &str) -> PathBuf {
    let (no, count, total_tensors) = split;
    write(
        dir,
        name,
        Builder::new()
            .str("general.architecture", "qwen4exp")
            .u32("qwen4exp.block_count", 41)
            .u32("qwen4exp.embedding_length", 2048)
            .u32("qwen4exp.embedding_length_per_layer_input", NE0 as u32)
            .u32_array("qwen4exp.ple.head_offsets", &[0, 10, 20])
            .u32_array("qwen4exp.ple.head_vocab_sizes", &[10, 10, 10])
            .u32("split.no", no)
            .u32("split.count", count)
            .u32("split.tensors.count", total_tensors)
            .tensor(tensor)
            .build(),
    )
}

#[test]
fn explicit_ple_recovery_counts_a_present_uppercase_extension_shard() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join("model");
    let first = split_model_piece(&dir, "set-00001-of-00003.gguf", (0, 3, 3), "blk.0.attn_q.weight");
    let second = split_model_piece(&dir, "set-00002-of-00003.GGUF", (1, 3, 3), "blk.1.attn_q.weight");
    // The strict opener sees the uppercase middle shard and refuses only the missing last piece.
    assert!(matches!(ModelFiles::from_gguf(&first), Err(Error::ShardMissing { .. })));
    let chosen = ple_table(&t.path().join("shared"), "ple.gguf", NE0, ROWS, Some((2, 3, 3)), 1);
    let model = qwen4::open_gguf_with_ple(&first, Some(&chosen))
        .unwrap_or_else(|e| panic!("uppercase middle shard must count for the split proof: {e:?}"));
    assert_eq!(model.shards.len(), 2);
    assert_eq!(model.shards[0], first);
    let second_name = model.shards[1].file_name().unwrap().to_string_lossy().into_owned();
    assert!(second_name.eq_ignore_ascii_case("set-00002-of-00003.GGUF"), "{second_name}");
    assert!(model.shards.iter().all(|p| p.is_file()));
    assert_eq!(qwen4::gguf_ple_source_with(&model, Some(&chosen)).unwrap(), Some(chosen));
    let _ = second;
}

#[test]
fn explicit_ple_recovery_refuses_ambiguous_uppercase_last_shard_variants() {
    if cfg!(windows) {
        return;
    }
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join("model");
    let first = split_model_piece(&dir, "set-00001-of-00002.gguf", (0, 2, 2), "blk.0.attn_q.weight");
    // Two distinct extension spellings of the final part exist; they are real weight shards, not a
    // missing piece that an explicit PLE table could replace.
    split_model_piece(&dir, "set-00002-of-00002.GGUF", (1, 2, 2), "blk.1.attn_q.weight");
    split_model_piece(&dir, "set-00002-of-00002.Gguf", (1, 2, 2), "blk.1.attn_q.weight");
    let chosen = ple_table(&t.path().join("shared"), "ple.gguf", NE0, ROWS, Some((1, 2, 2)), 1);
    assert!(matches!(ModelFiles::from_gguf(&first), Err(Error::ShardMissing { .. })));
    let e = qwen4::open_gguf_with_ple(&first, Some(&chosen)).unwrap_err();
    assert_eq!(e.coded().code, Code::ShardMissing, "{e}");
    assert_eq!(e.coded().params.get("ple_reason").and_then(|v| v.as_str()), Some("split_proof"), "{:?}", e.coded().params);
    // Keep both real files in place: the refusal must not delete, rename or move either one.
    assert!(dir.join("set-00002-of-00002.GGUF").is_file() && dir.join("set-00002-of-00002.Gguf").is_file());
}
