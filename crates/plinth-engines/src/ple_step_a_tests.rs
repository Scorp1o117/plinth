//! Step A tests for item 429: harden the existing Strata PLE selection without opening a missing shard fill.
//!
//! Every GGUF here is a tiny synthetic header. No engine runs, no real model or user data is touched.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use plinth_core::msg::{Code, HasCode};

use crate::adapter::{EngineAdapter, NoProgress, ProgressEvent};
use crate::gateway::{Gateway, GatewayConfig};
use crate::host::EngineHost;
use crate::supervisor::StartOptions;
use crate::error::Error;
use crate::gguf::testutil::Builder;
use crate::hardware::HardwareFacts;
use crate::library::Library;
use crate::model_digest;
use crate::qwen4::{self, PLE_TENSOR};
use crate::strata::StrataAdapter;
use crate::types::*;
use crate::qwen4_tests::{qwen35, run_args, stamp_strata_gguf, strata_build, value_after};

const ROWS: u64 = 32;
const NE0: u64 = 128;
const Q8_0: u32 = 8;
const BF16: u32 = 30;
const F32: u32 = 0;

fn tensor_bytes(ty: u32, ne0: u64, rows: u64) -> usize {
    let (_, block, bytes) = plinth_hub::gguf::ggml_type_info(ty).expect("a known ggml type");
    ((ne0 * rows + block - 1) / block * bytes) as usize
}

/// A qwen4 model header with (or without) the PLE metadata. It has one ordinary tensor and no PLE tensor of its own.
fn qwen4_model(dir: &Path, name: &str, ple_meta: bool) -> PathBuf {
    let mut b = Builder::new().str("general.architecture", "qwen4exp").u32("qwen4exp.block_count", 41);
    if ple_meta {
        b = b
            .u32("qwen4exp.embedding_length", 2048)
            .u32("qwen4exp.embedding_length_per_layer_input", NE0 as u32)
            .u32_array("qwen4exp.ple.head_offsets", &[0, 10, 20])
            .u32_array("qwen4exp.ple.head_vocab_sizes", &[10, 10, 10]);
    }
    let bytes = b.tensor("blk.0.attn_q.weight").build();
    std::fs::create_dir_all(dir).unwrap();
    let p = dir.join(name);
    std::fs::write(&p, bytes).unwrap();
    p
}

/// A standalone PLE table: one tensor, no architecture (like the published Unsloth/ngram files), its data filling the data
/// section exactly. `last` flips one data byte so two files of the same size differ in content.
fn ple_table(dir: &Path, name: &str, ne0: u64, rows: u64, ty: u32, last: u8) -> PathBuf {
    let mut bytes = Builder::new().tensor_typed(PLE_TENSOR, &[ne0, rows], ty, 0).data(tensor_bytes(ty, ne0, rows)).build();
    if let Some(b) = bytes.last_mut() {
        *b = *b ^ last;
    }
    std::fs::create_dir_all(dir).unwrap();
    let p = dir.join(name);
    std::fs::write(&p, bytes).unwrap();
    p
}

fn write_bytes(dir: &Path, name: &str, bytes: Vec<u8>) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let p = dir.join(name);
    std::fs::write(&p, bytes).unwrap();
    p
}

/// A two-part set: `first_ple` / `second_ple` say which part carries the table; a part without it is an ordinary model header.
fn two_part(dir: &Path, first_ple: bool, second_ple: bool) -> ModelFiles {
    let make = |part: u8, ple: bool| -> PathBuf {
        let name = format!("set-{part:05}-of-00002.gguf");
        if ple {
            ple_table(dir, &name, NE0, ROWS, Q8_0, part)
        } else {
            qwen4_model(dir, &name, true)
        }
    };
    let p1 = make(1, first_ple);
    let _p2 = make(2, second_ple);
    ModelFiles::from_gguf(&p1).unwrap()
}

struct Events(std::sync::Mutex<Vec<ProgressEvent>>);

impl crate::adapter::Progress for Events {
    fn event(&self, ev: ProgressEvent) {
        self.0.lock().unwrap().push(ev);
    }
}

#[test]
fn the_selected_ple_table_is_validated_against_the_gguf_structure_and_the_model_header() {
    let t = tempfile::tempdir().unwrap();
    let model_path = qwen4_model(t.path(), "model.gguf", true);
    let model = ModelFiles::from_gguf(&model_path).unwrap();
    let dir = t.path().join("ple");

    // legitimate tables: Q8_0 and BF16, ne0 from the model header, rows covering the model's head ranges (not an exact row
    // count: two extra rows are padding, like the 498 rows of the published header). Both must pass.
    for (tag, ty) in [("q8", Q8_0), ("bf16", BF16)] {
        let p = ple_table(&dir, &format!("valid-{tag}.gguf"), NE0, 32, ty, 1);
        assert_eq!(qwen4::validate_ple_file(&p).unwrap(), p, "{tag}");
        assert_eq!(qwen4::gguf_ple_source_with(&model, Some(&p)).unwrap(), Some(p), "{tag}");
    }
    let padded = ple_table(&dir, "padded.gguf", NE0, 40, Q8_0, 1);
    assert_eq!(qwen4::gguf_ple_source_with(&model, Some(&padded)).unwrap(), Some(padded));

    // wrong architecture: another model's header containing the tensor name is not a PLE table for this model
    let wrong_arch = Builder::new()
        .str("general.architecture", "llama")
        .tensor_typed(PLE_TENSOR, &[NE0, ROWS], Q8_0, 0)
        .data(tensor_bytes(Q8_0, NE0, ROWS))
        .build();
    let p = write_bytes(&dir, "wrong-arch.gguf", wrong_arch);
    assert_eq!(qwen4::gguf_ple_source_with(&model, Some(&p)).unwrap_err().coded().code, Code::StrataNoPleSource);

    // a LoRA adapter file that happens to carry a PLE-named tensor is refused
    let adapter = Builder::new()
        .str("general.type", "adapter")
        .tensor_typed(PLE_TENSOR, &[NE0, ROWS], Q8_0, 0)
        .data(tensor_bytes(Q8_0, NE0, ROWS))
        .build();
    let p = write_bytes(&dir, "adapter.gguf", adapter);
    assert_eq!(qwen4::gguf_ple_source_with(&model, Some(&p)).unwrap_err().coded().code, Code::StrataNoPleSource);

    // wrong shape (ne0 != embedding_length_per_layer_input)
    let p = ple_table(&dir, "wrong-shape.gguf", 64, ROWS, Q8_0, 1);
    assert_eq!(qwen4::gguf_ple_source_with(&model, Some(&p)).unwrap_err().coded().code, Code::StrataNoPleSource);

    // wrong type (F32 is not a format the Strata PLE reader supports)
    let p = ple_table(&dir, "wrong-type.gguf", NE0, ROWS, F32, 1);
    assert_eq!(qwen4::gguf_ple_source_with(&model, Some(&p)).unwrap_err().coded().code, Code::StrataNoPleSource);

    // too few rows for the model header's head_offsets/head_vocab_sizes
    let p = ple_table(&dir, "short-rows.gguf", NE0, 16, Q8_0, 1);
    assert_eq!(qwen4::gguf_ple_source_with(&model, Some(&p)).unwrap_err().coded().code, Code::StrataNoPleSource);

    // truncated tensor data: the header still lists the tensor, the data section does not hold it
    let p = ple_table(&dir, "truncated.gguf", NE0, ROWS, Q8_0, 1);
    let len = std::fs::metadata(&p).unwrap().len();
    std::fs::OpenOptions::new().write(true).open(&p).unwrap().set_len(len - 16).unwrap();
    assert_eq!(qwen4::gguf_ple_source_with(&model, Some(&p)).unwrap_err().coded().code, Code::StrataNoPleSource);

    // a table-only file with extra trailing bytes is damaged/wrong (Strata's fill-the-data-section contract)
    let mut bytes = std::fs::read(ple_table(&dir, "trailing-src.gguf", NE0, ROWS, Q8_0, 1)).unwrap();
    bytes.extend(vec![0u8; 16]);
    let extra = write_bytes(&dir, "trailing.gguf", bytes);
    assert_eq!(qwen4::gguf_ple_source_with(&model, Some(&extra)).unwrap_err().coded().code, Code::StrataNoPleSource);

    // a chosen file with the PLE tensor plus another weight tensor is not a standalone PLE table
    let extra_tensor = Builder::new()
        .tensor_typed(PLE_TENSOR, &[NE0, ROWS], Q8_0, 0)
        .tensor_typed("blk.0.attn_q.weight", &[4, 4], F32, tensor_bytes(Q8_0, NE0, ROWS) as u64)
        .data(tensor_bytes(Q8_0, NE0, ROWS) + 64)
        .build();
    let p = write_bytes(&dir, "extra-tensor.gguf", extra_tensor);
    assert_eq!(qwen4::gguf_ple_source_with(&model, Some(&p)).unwrap_err().coded().code, Code::StrataNoPleSource);
    assert_eq!(qwen4::validate_ple_file(&p).unwrap_err().coded().code, Code::StrataNoPleSource);

    // an automatically discovered PLE part is validated too: a malformed table in the model's own shard is refused
    let bad_dir = t.path().join("auto-bad");
    let p1 = qwen4_model(&bad_dir, "set-00001-of-00002.gguf", true);
    let _p2 = ple_table(&bad_dir, "set-00002-of-00002.gguf", 64, ROWS, Q8_0, 1);
    let m_auto_bad = ModelFiles::from_gguf(&p1).unwrap();
    assert_eq!(qwen4::gguf_ple_source_with(&m_auto_bad, None).unwrap_err().coded().code, Code::StrataNoPleSource);

    // the model whose own header declares no PLE still accepts a valid chosen table (issue #165)
    let q35 = qwen35(t.path(), "qwen35.gguf");
    let m35 = ModelFiles::from_gguf(&q35).unwrap();
    let p = ple_table(&dir, "for-qwen35.gguf", NE0, ROWS, Q8_0, 1);
    assert_eq!(qwen4::gguf_ple_source_with(&m35, Some(&p)).unwrap(), Some(p));
}

#[test]
fn the_ple_reader_matches_the_engine_types_and_metadata_contract() {
    let t = tempfile::tempdir().unwrap();
    let model_path = qwen4_model(t.path(), "model.gguf", true);
    let model = ModelFiles::from_gguf(&model_path).unwrap();
    let dir = t.path().join("ple");

    // I8 needs strata.ple.format + a positive strata.ple.scale (the Strata engine's FP8/NVFP4 contract)
    let bare = Builder::new().tensor_typed(PLE_TENSOR, &[NE0, ROWS], 24, 0).data(tensor_bytes(24, NE0, ROWS)).build();
    let p = write_bytes(&dir, "i8-bare.gguf", bare);
    assert_eq!(qwen4::gguf_ple_source_with(&model, Some(&p)).unwrap_err().coded().code, Code::StrataNoPleSource);

    let fp8 = Builder::new()
        .str("strata.ple.format", "f8_e4m3")
        .f32("strata.ple.scale", 0.5)
        .tensor_typed(PLE_TENSOR, &[NE0, ROWS], 24, 0)
        .data(tensor_bytes(24, NE0, ROWS))
        .build();
    let p = write_bytes(&dir, "fp8.gguf", fp8);
    assert_eq!(qwen4::gguf_ple_source_with(&model, Some(&p)).unwrap(), Some(p));

    // NVFP4 row bytes for the 128-wide geometry: 128/2 + 128/16 = 72
    let nvfp4 = Builder::new()
        .str("strata.ple.format", "nvfp4x16")
        .f32("strata.ple.scale", 0.5)
        .tensor_typed(PLE_TENSOR, &[72, ROWS], 24, 0)
        .data(tensor_bytes(24, 72, ROWS))
        .build();
    let p = write_bytes(&dir, "nvfp4.gguf", nvfp4);
    assert_eq!(qwen4::gguf_ple_source_with(&model, Some(&p)).unwrap(), Some(p));
}

#[test]
fn explicit_selection_auto_discovery_and_multiple_sources_refuse_conflicts_instead_of_ignoring_them() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join("set");

    // model already holds its PLE in part 2; choosing another valid table is a conflict, not a silent ignore
    let m = two_part(&dir.join("auto-second"), false, true);
    let auto = m.shards[1].clone();
    assert_eq!(qwen4::gguf_ple_source_with(&m, None).unwrap(), Some(auto.clone()));
    assert_eq!(qwen4::gguf_ple_source_with(&m, Some(&auto)).unwrap(), Some(auto.clone()), "the same file is not a conflict");
    let other = ple_table(t.path(), "elsewhere.gguf", NE0, ROWS, Q8_0, 2);
    assert!(qwen4::gguf_ple_source_with(&m, Some(&other)).is_err(), "an explicit different PLE must not be ignored");
    let gone = t.path().join("gone.gguf");
    assert!(qwen4::gguf_ple_source_with(&m, Some(&gone)).is_err(), "an explicit missing PLE must not be ignored");
    // the adapter's plan refuses the same conflict before picking a build or converting
    let strata = StrataAdapter::new(Library::new(t.path().join("lib")));
    assert_eq!(
        strata.plan(&m, &LaunchOptions { ple_gguf: Some(other.clone()), ..Default::default() }).unwrap_err().coded().code,
        Code::StrataNoPleSource
    );
    assert_eq!(
        strata.plan(&m, &LaunchOptions { ple_gguf: Some(gone.clone()), ..Default::default() }).unwrap_err().coded().code,
        Code::StrataNoPleSource
    );

    // two parts both list the PLE tensor: no silent pick of the first; an explicit choice of one is honoured
    let m2 = two_part(&dir.join("two-holders"), true, true);
    assert!(qwen4::gguf_ple_source_with(&m2, None).is_err(), "two sources without a choice must refuse");
    assert_eq!(qwen4::gguf_ple_source_with(&m2, Some(&m2.shards[1])).unwrap(), Some(m2.shards[1].clone()));
    assert_eq!(qwen4::gguf_ple_source_with(&m2, Some(&m2.shards[0])).unwrap(), Some(m2.shards[0].clone()));

    // the model's own single file holding PLE plus weights is still its own PLE source (no choice, no conflict)
    let own = crate::qwen4_tests::gguf(t.path(), "own.gguf", true, 1);
    let m3 = ModelFiles::from_gguf(&own).unwrap();
    assert_eq!(qwen4::gguf_ple_source_with(&m3, None).unwrap(), Some(own));
}

#[test]
fn a_normal_missing_shard_is_still_shard_missing_even_with_a_chosen_ple_present() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join("missing");
    let p1 = qwen4_model(&dir, "set-00001-of-00002.gguf", true);
    // the differently named PLE table is right beside it, but step A does not fill a missing shard with it
    let _ple = ple_table(&dir, "Qwen4-35B-A3B-UD-Q6_K_XL-00002-of-00002.gguf", NE0, ROWS, Q8_0, 1);
    let e = ModelFiles::from_gguf(&p1).unwrap_err();
    assert!(matches!(e, Error::ShardMissing { expected: 2, .. }), "{e}");
    assert!(e.to_string().contains("set-00002-of-00002.gguf"), "{e}");
}

#[test]
fn the_selected_ple_content_identity_is_approved_and_rechecked_after_replacements() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    strata_build(&lib, t.path());
    let strata = StrataAdapter::new(lib.clone());
    let model_path = qwen4_model(t.path(), "single.gguf", true);
    let m = ModelFiles::from_gguf(&model_path).unwrap();
    let ple = ple_table(t.path(), "chosen.gguf", NE0, ROWS, Q8_0, 1);
    let opts = LaunchOptions { ple_gguf: Some(ple.clone()), ..Default::default() };

    // a plan without the read is a preview; resolving reads the model's part and the chosen PLE table once, with events
    let preview = strata.plan(&m, &opts).unwrap();
    assert!(!preview.input_identity.as_ref().unwrap().hashed);
    let log = Events(Default::default());
    let approved = strata.resolve_inputs(preview.clone(), &log).unwrap();
    let approved_id = approved.input_identity.clone().unwrap();
    assert!(approved_id.hashed && approved_id.approvable());
    let tasks: Vec<String> = log.0.lock().unwrap().iter().map(|e| e.task.clone()).collect();
    assert!(tasks.iter().any(|t| t == "hash ple"), "the chosen PLE is read by content too: {tasks:?}");
    assert_eq!(qwen4::check_approved_inputs(&lib, &approved).map_err(|e| e.to_string()), Ok(()));
    // the form, the prepared result and the command line all name the one chosen table
    stamp_strata_gguf(&lib, t.path(), &m);
    let prepared = strata.prepare(&approved, &NoProgress).unwrap();
    assert_eq!(prepared.artifacts.get("ple"), Some(&ple));
    assert_eq!(prepared.options.ple_gguf, Some(ple.clone()));
    let preset = strata.presets().remove(0);
    let hw = HardwareFacts::default();
    let spec = strata.launch_spec(&prepared, &preset, &hw);
    assert_eq!(PathBuf::from(value_after(&run_args(&spec), "--ple-gguf")), ple);
    assert_eq!(run_args(&strata.launch_spec_preview(&prepared, &preset, &hw).spec), run_args(&spec));
    assert!(approved.steps.iter().any(|s| s.contains("--ple-gguf") && s.contains("chosen.gguf")), "{:?}", approved.steps);

    // a second resolve reuses the recorded digest (no second 21 GB read) and keeps the same approval identity
    let again_events = Events(Default::default());
    let again = strata.resolve_inputs(approved.clone(), &again_events).unwrap();
    assert_eq!(again.input_identity, approved.input_identity);
    assert!(again_events.0.lock().unwrap().iter().all(|e| e.task != "hash ple"), "a cached read is not repeated");

    // replacement at the same path with the same size and another valid content: the old plan and approval no longer hold
    let mut bytes = std::fs::read(&ple).unwrap();
    *bytes.last_mut().unwrap() ^= 0x55;
    std::fs::write(&ple, &bytes).unwrap();
    std::fs::File::options().write(true).open(&ple).unwrap().set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(30)).unwrap();
    assert_eq!(std::fs::metadata(&ple).unwrap().len() as usize, bytes.len());

    let fresh_preview = strata.plan(&m, &opts).unwrap();
    assert_eq!(qwen4::check_against_approved(&approved_id, &fresh_preview).unwrap_err().coded().code, Code::PlanInputChanged);
    assert_eq!(qwen4::check_approved_inputs(&lib, &approved).unwrap_err().coded().code, Code::PlanInputChanged);
    assert_eq!(strata.prepare(&approved, &NoProgress).unwrap_err().coded().code, Code::PlanInputChanged, "nothing prepares a replaced PLE");
    assert_eq!(strata.prepared_readonly(&approved).unwrap_err().coded().code, Code::PlanInputChanged);

    // reading again hashes the new content (not a cache from the old version) and still differs from the approval
    let fresh = strata.resolve_inputs(fresh_preview, &NoProgress).unwrap();
    assert_ne!(fresh.input_identity, approved.input_identity);
    assert_eq!(qwen4::check_against_approved(&approved_id, &fresh).unwrap_err().coded().code, Code::PlanInputChanged);
    let new_hash = plinth_core::hash::sha256_bytes(&bytes);
    assert_eq!(model_digest::known(&lib, &ple).as_deref(), Some(new_hash.as_str()));
    assert_eq!(strata.prepare(&fresh, &NoProgress).map(|_| ()).map_err(|e| e.coded().code), Ok(()));
}

#[test]
fn a_same_path_same_size_replacement_with_the_old_time_does_not_reuse_the_recorded_ple_digest() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    strata_build(&lib, t.path());
    let strata = StrataAdapter::new(lib.clone());
    let model_path = qwen4_model(t.path(), "single.gguf", true);
    let m = ModelFiles::from_gguf(&model_path).unwrap();
    let ple = ple_table(t.path(), "chosen.gguf", NE0, ROWS, Q8_0, 1);
    let opts = LaunchOptions { ple_gguf: Some(ple.clone()), ..Default::default() };
    let approved = strata.resolve_inputs(strata.plan(&m, &opts).unwrap(), &NoProgress).unwrap();
    let approved_id = approved.input_identity.clone().unwrap();
    let old_time = std::fs::metadata(&ple).unwrap().modified().unwrap();
    let old_len = std::fs::metadata(&ple).unwrap().len();

    // another file of the same size takes the same path by rename and carries the old modification time: the path/size/time
    // cache alone would answer with the old digest; the recorded file identity makes the record no longer apply.
    let replacement = ple_table(t.path(), "replacement.gguf", NE0, ROWS, Q8_0, 2);
    std::fs::File::options().write(true).open(&replacement).unwrap().set_modified(old_time).unwrap();
    std::fs::rename(&replacement, &ple).unwrap();
    assert_eq!(std::fs::metadata(&ple).unwrap().len(), old_len);
    let fresh_preview = strata.plan(&m, &opts).unwrap();
    assert_eq!(qwen4::check_against_approved(&approved_id, &fresh_preview).unwrap_err().coded().code, Code::PlanInputChanged);
    let fresh = strata.resolve_inputs(fresh_preview, &NoProgress).unwrap();
    assert_ne!(fresh.input_identity, approved.input_identity);
    assert_eq!(qwen4::check_against_approved(&approved_id, &fresh).unwrap_err().coded().code, Code::PlanInputChanged);
    let new_hash = plinth_core::hash::sha256_bytes(&std::fs::read(&ple).unwrap());
    assert_eq!(model_digest::known(&lib, &ple).as_deref(), Some(new_hash.as_str()), "the new bytes were hashed, not the old cache");
}

#[test]
fn an_in_place_same_size_and_time_edit_does_not_answer_from_the_old_ple_record() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    strata_build(&lib, t.path());
    let strata = StrataAdapter::new(lib.clone());
    let model_path = qwen4_model(t.path(), "single.gguf", true);
    let m = ModelFiles::from_gguf(&model_path).unwrap();
    let ple = ple_table(t.path(), "chosen.gguf", NE0, ROWS, Q8_0, 1);
    let opts = LaunchOptions { ple_gguf: Some(ple.clone()), ..Default::default() };
    let approved = strata.resolve_inputs(strata.plan(&m, &opts).unwrap(), &NoProgress).unwrap();
    let approved_id = approved.input_identity.clone().unwrap();
    let old_time = std::fs::metadata(&ple).unwrap().modified().unwrap();

    // write another valid table over the same path in place (same file identity) and give back the old time; the byte
    // sample/witness in the digest record no longer fits, so the next read hashes the new bytes instead of reusing the record.
    let mut bytes = std::fs::read(&ple).unwrap();
    *bytes.last_mut().unwrap() ^= 0x66;
    std::fs::write(&ple, &bytes).unwrap();
    std::fs::File::options().write(true).open(&ple).unwrap().set_modified(old_time).unwrap();
    let fresh_preview = strata.plan(&m, &opts).unwrap();
    assert_eq!(qwen4::check_against_approved(&approved_id, &fresh_preview).unwrap_err().coded().code, Code::PlanInputChanged);
    let fresh = strata.resolve_inputs(fresh_preview, &NoProgress).unwrap();
    assert_eq!(qwen4::check_against_approved(&approved_id, &fresh).unwrap_err().coded().code, Code::PlanInputChanged);
    let new_hash = plinth_core::hash::sha256_bytes(&bytes);
    assert_eq!(model_digest::known(&lib, &ple).as_deref(), Some(new_hash.as_str()), "the edited bytes were hashed, not the old cache");
}

#[test]
fn resolved_inputs_resolves_the_same_ple_and_refuses_a_conflict_before_the_estimate() {
    use crate::adapter::SideInputs;
    use crate::inputs::ResolvedInputs;
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join("set");
    let m = two_part(&dir, false, true);
    let ple = m.shards[1].clone();
    let opts = LaunchOptions::default();
    let inputs = ResolvedInputs::resolve(&m, &opts, SideInputs::for_engine(EngineId::Strata)).unwrap();
    assert!(inputs.lock_paths().contains(&ple), "the model's own PLE part is locked with the other model files");
    assert_eq!(inputs.options(&opts).ple_gguf, None);

    // an in-place edit of the selected PLE part after the estimate (same inode and size) is refused by the resolved set too
    let mut bytes = std::fs::read(&ple).unwrap();
    *bytes.last_mut().unwrap() ^= 0x44;
    std::fs::write(&ple, &bytes).unwrap();
    let why = inputs.check(&m).unwrap_err();
    assert!(why.contains("PLE table") && why.contains("changed"), "{why}");

    let other = ple_table(t.path(), "other.gguf", NE0, ROWS, Q8_0, 2);
    let opts = LaunchOptions { ple_gguf: Some(other), ..Default::default() };
    assert!(ResolvedInputs::resolve(&m, &opts, SideInputs::for_engine(EngineId::Strata)).is_err(), "the conflict is refused before estimating");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_host_refuses_a_selected_ple_that_changed_between_approval_and_start() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    strata_build(&lib, t.path());
    let strata = StrataAdapter::new(lib.clone());
    let model_path = qwen4_model(t.path(), "single.gguf", true);
    let m = ModelFiles::from_gguf(&model_path).unwrap();
    let ple = ple_table(t.path(), "chosen.gguf", NE0, ROWS, Q8_0, 1);
    let opts = LaunchOptions { ple_gguf: Some(ple.clone()), ..Default::default() };
    stamp_strata_gguf(&lib, t.path(), &m);
    let approved = strata.resolve_inputs(strata.plan(&m, &opts).unwrap(), &NoProgress).unwrap();
    let approved_id = approved.input_identity.clone().unwrap();

    // unchanged: the host passes the approval and reaches the engine start (the fake control server is not a program, so
    // the launch itself fails; what matters is that the approval did not refuse it)
    let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), ..Default::default() }).await.unwrap();
    let host = EngineHost::new(lib.clone(), gw);
    let adapter: Arc<dyn EngineAdapter> = Arc::new(StrataAdapter::new(lib.clone()));
    let e = host
        .switch_to_approved(adapter, &m, &opts, PresetId::Balanced, &HardwareFacts::default(), &StartOptions::default(), Some(&approved_id), &NoProgress)
        .await
        .unwrap_err();
    assert!(!matches!(e.coded().code, Code::PlanInputChanged | Code::PlanInputsUnresolved), "the unchanged PLE passes the approval check: {e}");
    assert!(host.running().is_none());

    // the same PLE path and size replaced after approval: refused before anything is started
    let mut bytes = std::fs::read(&ple).unwrap();
    *bytes.last_mut().unwrap() ^= 0x33;
    std::fs::write(&ple, &bytes).unwrap();
    std::fs::File::options().write(true).open(&ple).unwrap().set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(30)).unwrap();
    let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), ..Default::default() }).await.unwrap();
    let host = EngineHost::new(lib.clone(), gw);
    let adapter: Arc<dyn EngineAdapter> = Arc::new(StrataAdapter::new(lib.clone()));
    let e = host
        .switch_to_approved(adapter, &m, &opts, PresetId::Balanced, &HardwareFacts::default(), &StartOptions::default(), Some(&approved_id), &NoProgress)
        .await
        .unwrap_err();
    assert_eq!(e.coded().code, Code::PlanInputChanged, "the changed PLE is refused at the host start: {e}");
    assert_eq!(e.coded().params["model"], "single");
    assert!(host.running().is_none(), "nothing was started on the changed PLE");
}

#[test]
fn a_saved_external_ple_resolves_through_modelmeta_into_the_plan_and_approval_identity() {
    use crate::adapter::SideInputs;
    use crate::modelmeta::{resolve_ple, ModelStore};

    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    strata_build(&lib, t.path());
    let strata = StrataAdapter::new(lib.clone());
    let side = SideInputs::for_engine(EngineId::Strata);
    let model_dir = lib.root().join("models/o/plain/main");
    let model_path = qwen4_model(&model_dir, "model.gguf", true);
    let model_id = "o/plain/main/model.gguf";
    let ple = ple_table(&lib.root().join("models/o/shared/main"), "PLE.gguf", NE0, ROWS, Q8_0, 1);
    let ple_id = "o/shared/main/PLE.gguf";
    let store = ModelStore::new(&lib);
    store.set_ple_gguf(model_id, Some(ple_id)).unwrap();
    let meta = store.get(model_id).unwrap();
    let resolved = resolve_ple(&lib, model_id, &meta, None, side).unwrap().unwrap();
    assert_eq!(resolved, ple);

    let m = ModelFiles::from_gguf(&model_path).unwrap();
    stamp_strata_gguf(&lib, t.path(), &m);
    let opts = LaunchOptions { ple_gguf: Some(resolved), ..Default::default() };
    let preview = strata.plan(&m, &opts).unwrap();
    let log = Events(Default::default());
    let approved = strata.resolve_inputs(preview, &log).unwrap();
    assert!(log.0.lock().unwrap().iter().any(|e| e.task == "hash ple"));
    let approved_id = approved.input_identity.clone().unwrap();
    assert!(approved_id.hashed && approved_id.approvable());
    let prepared = strata.prepare(&approved, &NoProgress).unwrap();
    let preset = strata.presets().remove(0);
    let spec = strata.launch_spec(&prepared, &preset, &HardwareFacts::default());
    assert_eq!(PathBuf::from(value_after(&run_args(&spec), "--ple-gguf")), ple);

    // replacing the saved table after approval is still refused before prepare and by a fresh plan
    let mut bytes = std::fs::read(&ple).unwrap();
    *bytes.last_mut().unwrap() ^= 0x5a;
    std::fs::write(&ple, &bytes).unwrap();
    std::fs::File::options().write(true).open(&ple).unwrap().set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(30)).unwrap();
    assert_eq!(strata.prepare(&approved, &NoProgress).unwrap_err().coded().code, Code::PlanInputChanged);
    let fresh = strata.plan(&m, &opts).unwrap();
    assert_eq!(qwen4::check_against_approved(&approved_id, &fresh).unwrap_err().coded().code, Code::PlanInputChanged);
}

#[test]
fn a_saved_weight_carrying_model_shard_resolves_through_modelmeta_into_the_launch() {
    use crate::adapter::SideInputs;
    use crate::modelmeta::{resolve_ple, ModelStore};
    use crate::qwen4_tests::gguf;

    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    strata_build(&lib, t.path());
    let strata = StrataAdapter::new(lib.clone());
    let side = SideInputs::for_engine(EngineId::Strata);
    let model_path = gguf(&lib.root().join("models/o/own/main"), "model.gguf", true, 1);
    let model_id = "o/own/main/model.gguf";
    let store = ModelStore::new(&lib);
    store.set_ple_gguf(model_id, Some(model_id)).unwrap();
    let meta = store.get(model_id).unwrap();
    assert_eq!(meta.ple_gguf.as_deref(), Some(model_id));
    let resolved = resolve_ple(&lib, model_id, &meta, None, side).unwrap().unwrap();
    assert_eq!(resolved, model_path);

    let m = ModelFiles::from_gguf(&model_path).unwrap();
    stamp_strata_gguf(&lib, t.path(), &m);
    let opts = LaunchOptions { ple_gguf: Some(resolved), ..Default::default() };
    let approved = strata.resolve_inputs(strata.plan(&m, &opts).unwrap(), &NoProgress).unwrap();
    assert_eq!(qwen4::check_approved_inputs(&lib, &approved).map_err(|e| e.to_string()), Ok(()));
    let prepared = strata.prepare(&approved, &NoProgress).unwrap();
    assert_eq!(prepared.artifacts.get("ple"), Some(&model_path));
    let preset = strata.presets().remove(0);
    let spec = strata.launch_spec(&prepared, &preset, &HardwareFacts::default());
    assert_eq!(PathBuf::from(value_after(&run_args(&spec), "--ple-gguf")), model_path);
}

#[tokio::test(flavor = "multi_thread")]
async fn switching_between_two_valid_internal_ple_shards_rejects_the_old_approval() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    strata_build(&lib, t.path());
    let strata = StrataAdapter::new(lib.clone());
    let dir = t.path().join("split");
    let m = two_part(&dir, true, true);
    let first = m.shards[0].clone();
    let second = m.shards[1].clone();
    // A hard-link alias of the selected first shard is the same source, not a second file to hash.
    let alias = dir.join("alias-00001-of-00002.gguf");
    std::fs::hard_link(&first, &alias).unwrap();
    let opts_first = LaunchOptions { ple_gguf: Some(first.clone()), ..Default::default() };
    let opts_alias = LaunchOptions { ple_gguf: Some(alias.clone()), ..Default::default() };
    let opts_second = LaunchOptions { ple_gguf: Some(second.clone()), ..Default::default() };

    let log = Events(Default::default());
    let approved_plan = strata.resolve_inputs(strata.plan(&m, &opts_first).unwrap(), &log).unwrap();
    let approved = approved_plan.input_identity.clone().unwrap();
    assert!(approved.hashed);
    let tasks: Vec<String> = log.0.lock().unwrap().iter().map(|e| e.task.clone()).collect();
    assert!(!tasks.iter().any(|t| t == "hash ple"), "an internal PLE shard is hashed once as model weights, not again as a side file: {tasks:?}");

    let alias_identity = qwen4::input_identity_with_ple(&lib, &m, Some(&alias)).unwrap();
    assert_eq!(alias_identity, approved, "a hard-link alias of the selected shard resolves to the same approval identity");
    let alias_plan = strata.plan(&m, &opts_alias).unwrap();
    assert_eq!(alias_plan.input_identity, Some(approved.clone()), "the launch choice through the hard-link alias agrees with the shard it names");

    let switched_preview = strata.plan(&m, &opts_second).unwrap();
    assert_eq!(
        approved_plan.derived.as_ref().map(|d| &d.fingerprint),
        switched_preview.derived.as_ref().map(|d| &d.fingerprint),
        "the selected PLE shard stays out of the conversion fingerprint"
    );
    assert_ne!(switched_preview.input_identity, Some(approved.clone()), "choosing the other internal PLE shard changes the approval identity");
    assert_eq!(qwen4::check_against_approved(&approved, &switched_preview).unwrap_err().coded().code, Code::PlanInputChanged);

    stamp_strata_gguf(&lib, t.path(), &m);
    let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), ..Default::default() }).await.unwrap();
    let host = EngineHost::new(lib.clone(), gw);
    let adapter: Arc<dyn EngineAdapter> = Arc::new(StrataAdapter::new(lib.clone()));
    let e = host
        .switch_to_approved(adapter, &m, &opts_second, PresetId::Balanced, &HardwareFacts::default(), &StartOptions::default(), Some(&approved), &NoProgress)
        .await
        .unwrap_err();
    assert_eq!(e.coded().code, Code::PlanInputChanged, "the host refuses the old approval after the internal PLE source switches: {e}");
    assert!(host.running().is_none(), "nothing was started on the switched PLE source");
}
