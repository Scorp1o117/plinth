//! Backend regression tests for explicit shared companions from the import preview.
//!
//! Fixtures are synthetic GGUF headers and temporary libraries under the isolated task
//! root. No real model, GPU, network, library configuration or external engine is used.

use super::*;
use plinth_engines::adapter::SideInputs;
use plinth_engines::modelmeta::{resolve_ple, resolve_ple_with_model_path, MmprojSetting};
use plinth_engines::types::EngineId;
use plinth_hub::gguf::builder::{GgufBuilder, V};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const Q4_REF: (&str, &str) = ("local/Mixed", "Model-Q4_K_M.gguf");
const Q8_REF: (&str, &str) = ("local/Mixed", "Model-Q8_0.gguf");
const VISION_REF: (&str, &str) = ("local/Shared", "mmproj-F16.gguf");
const DRAFT_REF: (&str, &str) = ("local/Shared", "Model-MTP-Q8_0.gguf");
const PLE_REF: (&str, &str) = ("local/Shared", "Qwen4-35B-A3B-PLE-Q4.gguf");
const Q4_ID: &str = "local/Mixed/imported/Model-Q4_K_M.gguf";
const Q8_ID: &str = "local/Mixed/imported/Model-Q8_0.gguf";
const VISION_ID: &str = "local/Shared/imported/mmproj-F16.gguf";
const DRAFT_ID: &str = "local/Shared/imported/Model-MTP-Q8_0.gguf";
const PLE_ID: &str = "local/Shared/imported/Qwen4-35B-A3B-PLE-Q4.gguf";

fn write(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

fn model_gguf(fill: u8) -> Vec<u8> {
    let mut bytes = GgufBuilder::new()
        .kv("general.architecture", V::Str("qwen4exp".into()))
        .kv("qwen4exp.embedding_length", V::U32(2048))
        .kv("qwen4exp.embedding_length_per_layer_input", V::U32(128))
        .kv("qwen4exp.ple.head_offsets", V::ArrU32(vec![0, 10]))
        .kv("qwen4exp.ple.head_vocab_sizes", V::ArrU32(vec![10, 10]))
        .tensor("blk.0.attn_q.weight", &[4, 4], 0)
        .build(64);
    if let Some(last) = bytes.last_mut() {
        *last ^= fill;
    }
    bytes
}

fn ple_gguf(fill: u8, split: Option<(u32, u32, u32)>) -> Vec<u8> {
    let mut b = GgufBuilder::new();
    if let Some((no, count, tensors)) = split {
        b = b
            .kv("split.no", V::U32(no))
            .kv("split.count", V::U32(count))
            .kv("split.tensors.count", V::U32(tensors));
    }
    let table = (128u64 / 32 * 34 * 32) as usize;
    let mut bytes = b
        .tensor("per_layer_token_embd.weight", &[128, 32], 8)
        .build(table);
    if let Some(last) = bytes.last_mut() {
        *last ^= fill;
    }
    bytes
}

fn vision_gguf(fill: u8) -> Vec<u8> {
    let mut bytes = GgufBuilder::new()
        .kv("general.architecture", V::Str("clip".into()))
        .tensor("mm.0.weight", &[4, 4], 0)
        .build(64);
    if let Some(last) = bytes.last_mut() {
        *last ^= fill;
    }
    bytes
}

fn draft_gguf(fill: u8) -> Vec<u8> {
    let mut bytes = GgufBuilder::new()
        .kv("general.architecture", V::Str("qwen4exp".into()))
        .kv("qwen4exp.nextn_predict_layers", V::U32(1))
        .tensor("blk.99.nextn.eh_proj.weight", &[4, 4], 0)
        .build(64);
    if let Some(last) = bytes.last_mut() {
        *last ^= fill;
    }
    bytes
}

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
}

fn fixture() -> Fixture {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("lib");
    let mixed = root.join("models/local/Mixed/imported");
    write(&mixed.join("Model-Q4_K_M.gguf"), &model_gguf(4));
    write(&mixed.join("Model-Q8_0.gguf"), &model_gguf(8));
    let shared = root.join("models/local/Shared/imported");
    write(&shared.join("mmproj-F16.gguf"), &vision_gguf(0x22));
    write(&shared.join("Model-MTP-Q8_0.gguf"), &draft_gguf(0x11));
    write(
        &shared.join("Qwen4-35B-A3B-PLE-Q4.gguf"),
        &ple_gguf(0x33, None),
    );
    Fixture { _temp: temp, root }
}

fn r(candidate: &str, file: &str) -> SharedFileRef {
    SharedFileRef {
        candidate: candidate.to_string(),
        file: file.to_string(),
    }
}

fn request(
    role: &str,
    companion: (&str, &str),
    targets: &[(&str, &str)],
    profile: Option<&str>,
) -> SharedBindingRequest {
    SharedBindingRequest {
        role: role.to_string(),
        companion: r(companion.0, companion.1),
        models: targets.iter().map(|(c, f)| r(c, f)).collect(),
        profile: profile.map(str::to_string),
    }
}

/// All model/companion bytes, omitting settings and lock/temporary files.
fn sources(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, out);
                continue;
            }
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            if name == plinth_engines::modelmeta::FILE_NAME
                || name == format!("{}.lock", plinth_engines::modelmeta::FILE_NAME)
                || name == format!("{}.tmp", plinth_engines::modelmeta::FILE_NAME)
            {
                continue;
            }
            out.insert(p.clone(), std::fs::read(&p).unwrap());
        }
    }
    let mut out = BTreeMap::new();
    walk(&root.join("models"), &mut out);
    out
}

fn all_requests(profile: Option<&str>) -> Vec<SharedBindingRequest> {
    let targets = [Q4_REF, Q8_REF];
    vec![
        request("draft", DRAFT_REF, &targets, profile.or(Some("Shared MTP"))),
        request("vision", VISION_REF, &targets, None),
        request("ple", PLE_REF, &targets, None),
    ]
}

#[test]
fn explicit_three_roles_bind_multiple_versions_and_reopen_without_touching_sources() {
    let fx = fixture();
    let before = sources(&fx.root);
    let reports = apply_shared_bindings(&fx.root, &all_requests(None)).unwrap();
    let arr = reports.as_array().unwrap();
    assert_eq!(arr.len(), 3, "{reports}");
    for report in arr {
        assert_eq!(report["bound"], 2, "{report}");
        assert_eq!(report["refused"], 0, "{report}");
        assert_eq!(report["kept_existing"], 0, "{report}");
        assert!(report["models"]
            .as_array()
            .unwrap()
            .iter()
            .all(|m| m["state"] == "bound"));
    }

    let lib = plinth_engines::Library::new(&fx.root);
    let store = ModelStore::new(&lib);
    for id in [Q4_ID, Q8_ID] {
        let meta = store.get(id).unwrap();
        assert_eq!(
            meta.mmproj,
            MmprojSetting::File {
                file: VISION_ID.into()
            }
        );
        assert_eq!(meta.ple_gguf.as_deref(), Some(PLE_ID));
        assert_eq!(meta.default_profile.as_deref(), Some("Shared MTP"));
        let profile = meta.profile("Shared MTP").unwrap();
        assert_eq!(profile.draft_model.as_deref(), Some(DRAFT_ID));
    }
    assert_eq!(sources(&fx.root), before, "binding changed a source file");
    assert!(!fx.root.join("models/local/Shared/imported/plinth.model.json").exists());

    // Reopen: same library, new store, same saved identities; repeating is a no-op.
    let settings_bytes = std::fs::read(fx.root.join("models/local/Mixed/imported/plinth.model.json")).unwrap();
    let reopened = plinth_engines::Library::new(&fx.root);
    let store2 = ModelStore::new(&reopened);
    assert_eq!(store2.get(Q4_ID).unwrap().ple_gguf.as_deref(), Some(PLE_ID));
    let again = apply_shared_bindings(&fx.root, &all_requests(None)).unwrap();
    for report in again.as_array().unwrap() {
        assert_eq!(report["bound"], 0, "{report}");
        assert_eq!(report["already_bound"], 2, "{report}");
        assert!(report["models"]
            .as_array()
            .unwrap()
            .iter()
            .all(|m| m["state"] == "already_bound"));
    }
    assert_eq!(
        std::fs::read(fx.root.join("models/local/Mixed/imported/plinth.model.json")).unwrap(),
        settings_bytes
    );
    assert_eq!(sources(&fx.root), before);
}

#[test]
fn existing_explicit_choices_are_kept_and_never_silently_overwritten() {
    let fx = fixture();
    let other_ple = "local/OtherPLE/imported/other-ple.gguf";
    write(
        &fx.root.join("models").join(other_ple),
        &ple_gguf(0x44, None),
    );
    let other_vision = "local/Shared/imported/other-vision.gguf";
    write(
        &fx.root.join("models").join(other_vision),
        &vision_gguf(0x55),
    );

    let lib = plinth_engines::Library::new(&fx.root);
    let store = ModelStore::new(&lib);
    store.set_mmproj(Q4_ID, MmprojSetting::Off).unwrap();
    store.set_ple_gguf(Q4_ID, Some(other_ple)).unwrap();
    let mut off = plinth_engines::modelmeta::LaunchProfile::new("Shared MTP");
    off.tuning.drafting = Some(plinth_engines::types::Drafting::Off);
    store.save_profile(Q4_ID, off).unwrap();
    store.set_default_profile(Q4_ID, Some("Shared MTP")).unwrap();
    store
        .set_mmproj(
            Q8_ID,
            MmprojSetting::File {
                file: other_vision.into(),
            },
        )
        .unwrap();
    // Q4 alone: every role is an explicit choice and must leave the settings bytes untouched.
    let q4_bytes = std::fs::read(fx.root.join("models/local/Mixed/imported/plinth.model.json")).unwrap();
    let kept = apply_shared_bindings(
        &fx.root,
        &all_requests(None),
    )
    .unwrap();
    // Q8 has its own vision, while Q8 PLE/draft are unset and get bound; Q4 stays kept for every role.
    for report in kept.as_array().unwrap() {
        let q4 = report["models"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == Q4_ID)
            .unwrap();
        assert_eq!(q4["state"], "kept_existing", "{report}");
        assert!(q4["detail"].as_str().is_some_and(|d| !d.is_empty()));
    }
    assert_ne!(
        std::fs::read(fx.root.join("models/local/Mixed/imported/plinth.model.json")).unwrap(),
        q4_bytes,
        "Q8 was bound in the same settings file"
    );
    let q4 = store.get(Q4_ID).unwrap();
    assert_eq!(q4.mmproj, MmprojSetting::Off);
    assert_eq!(q4.ple_gguf.as_deref(), Some(other_ple));
    assert_eq!(q4.profile("Shared MTP").unwrap().tuning.drafting, Some(plinth_engines::types::Drafting::Off));
    assert_eq!(q4.profile("Shared MTP").unwrap().draft_model, None);
    let q8 = store.get(Q8_ID).unwrap();
    assert_eq!(
        q8.mmproj,
        MmprojSetting::File {
            file: other_vision.into()
        }
    );
    assert_eq!(q8.ple_gguf.as_deref(), Some(PLE_ID));
    assert_eq!(
        q8.profile("Shared MTP").unwrap().draft_model.as_deref(),
        Some(DRAFT_ID)
    );

    // Q4 alone again: all roles kept existing, so the engine writes nothing at all.
    let before = std::fs::read(fx.root.join("models/local/Mixed/imported/plinth.model.json")).unwrap();
    let targets = [Q4_REF];
    let only_q4 = vec![
        request("draft", DRAFT_REF, &targets, Some("Shared MTP")),
        request("vision", VISION_REF, &targets, None),
        request("ple", PLE_REF, &targets, None),
    ];
    let report = apply_shared_bindings(&fx.root, &only_q4).unwrap();
    for r in report.as_array().unwrap() {
        assert_eq!(r["kept_existing"], 1, "{r}");
        assert_eq!(r["bound"], 0, "{r}");
    }
    assert_eq!(
        std::fs::read(fx.root.join("models/local/Mixed/imported/plinth.model.json")).unwrap(),
        before,
        "a kept-existing request rewrote settings"
    );
}

#[test]
fn invalid_selections_and_arbitrary_paths_fail_before_any_write() {
    let fx = fixture();
    let before = sources(&fx.root);
    let bad_role = vec![request("mystery", VISION_REF, &[Q4_REF], None)];
    let missing_target = vec![request(
        "vision",
        VISION_REF,
        &[("local/Mixed", "Missing.gguf")],
        None,
    )];
    let wrong_kind = vec![request(
        "vision",
        ("local/Mixed", "Model-Q4_K_M.gguf"),
        &[Q8_REF],
        None,
    )];
    let traversal = vec![request(
        "ple",
        ("local/Shared", "../Shared/imported/Qwen4-35B-A3B-PLE-Q4.gguf"),
        &[Q4_REF],
        None,
    )];
    let absolute = vec![request(
        "ple",
        PLE_REF,
        &[("local/Mixed", "C:\\Windows\\win.ini")],
        None,
    )];
    let no_profile = vec![request("draft", DRAFT_REF, &[Q4_REF], None)];
    let bad_profile = vec![request("draft", DRAFT_REF, &[Q4_REF], Some("bad\nname"))];
    let no_targets = vec![request("vision", VISION_REF, &[], None)];

    // A valid first role followed by an invalid second role must write nothing either.
    let mut mixed = all_requests(None);
    mixed[1].models = Vec::new();
    for (name, requests) in [
        ("bad role", bad_role),
        ("missing target", missing_target),
        ("wrong kind", wrong_kind),
        ("traversal", traversal),
        ("absolute", absolute),
        ("no profile", no_profile),
        ("bad profile", bad_profile),
        ("no targets", no_targets),
        ("mixed valid/invalid", mixed),
    ] {
        if let Ok(report) = apply_shared_bindings(&fx.root, &requests) {
            panic!("{name} unexpectedly succeeded: {report}");
        }
    }
    let settings = fx.root.join("models/local/Mixed/imported/plinth.model.json");
    assert!(!settings.exists(), "invalid requests wrote settings");
    assert!(!fx.root.join("models/local/Shared/imported/plinth.model.json").exists());
    assert_eq!(sources(&fx.root), before);
}

#[test]
fn preview_lists_roles_without_writing_and_precheck_rejects_missing_refs() {
    let temp = tempfile::tempdir().unwrap();
    let src = temp.path().join("scan");
    write(&src.join("Model-Q4_K_M.gguf"), &model_gguf(4));
    write(&src.join("Model-Q8_0.gguf"), &model_gguf(8));
    write(&src.join("mmproj-F16.gguf"), &vision_gguf(0x22));
    write(&src.join("Model-MTP-Q8_0.gguf"), &draft_gguf(0x11));
    write(
        &src.join("Qwen4-35B-A3B-PLE-Q4.gguf"),
        &ple_gguf(0x33, None),
    );
    let scan = plinth_runtime::scan_import(&src).unwrap();
    assert_eq!(scan.candidates.len(), 1);
    let preview = crate::real::library::candidates_json_at(&scan.candidates, &src);
    let files = preview[0]["files"].as_array().unwrap();
    let kind = |name: &str| {
        files
            .iter()
            .find(|f| f["name"] == name)
            .and_then(|f| f["kind"].as_str())
            .unwrap_or("")
    };
    assert_eq!(kind("Model-Q4_K_M.gguf"), "model");
    assert_eq!(kind("Model-Q8_0.gguf"), "model");
    assert_eq!(kind("mmproj-F16.gguf"), "mmproj");
    assert_eq!(kind("Model-MTP-Q8_0.gguf"), "draft");
    assert_eq!(kind("Qwen4-35B-A3B-PLE-Q4.gguf"), "ple");
    assert!(!src.join("plinth.model.json").exists());

    let candidate = scan.candidates[0].id.as_str();
    let refs = |file: &str| SharedFileRef {
        candidate: candidate.to_string(),
        file: file.to_string(),
    };
    let target = refs("Model-Q4_K_M.gguf");
    let requests = vec![
        SharedBindingRequest {
            role: "vision".into(),
            companion: refs("mmproj-F16.gguf"),
            models: vec![target.clone(), refs("Model-Q8_0.gguf")],
            profile: None,
        },
        SharedBindingRequest {
            role: "ple".into(),
            companion: refs("Qwen4-35B-A3B-PLE-Q4.gguf"),
            models: vec![target.clone()],
            profile: None,
        },
    ];
    precheck_preview(&src, &scan.candidates, &requests).unwrap();

    // A stale selection must fail before the import creates any library files.
    assert!(precheck_preview(&src, &[], &requests).is_err());
    let mut missing = requests.clone();
    missing[0].companion.file = "not-there.gguf".into();
    assert!(precheck_preview(&src, &scan.candidates, &missing).is_err());
    let mut wrong_role = requests.clone();
    wrong_role[0].companion.file = "Model-Q4_K_M.gguf".into();
    assert!(precheck_preview(&src, &scan.candidates, &wrong_role).is_err());
    let mut traversal = requests;
    traversal[1].companion.file = "../evil.gguf".into();
    assert!(precheck_preview(&src, &scan.candidates, &traversal).is_err());
    assert!(!src.join("plinth.model.json").exists(), "precheck wrote settings");
}

#[test]
fn mixed_split_ple_binding_passes_the_verified_selected_path_and_reopens() {
    const FIRST: &str = "set-00001-of-00003.gguf";
    const SECOND: &str = "set-00002-of-00003.gguf";
    const PLE: &str = "Qwen4-35B-A3B-PLE-Q4.gguf";
    const ROW_ID: &str = "local/MixedSplit/imported/set-00001-of-00003.gguf";
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("lib");
    let source = temp.path().join("elsewhere").join("Split");
    let first = GgufBuilder::new()
        .kv("general.architecture", V::Str("qwen4exp".into()))
        .kv("qwen4exp.block_count", V::U32(41))
        .kv("qwen4exp.embedding_length", V::U32(2048))
        .kv("qwen4exp.embedding_length_per_layer_input", V::U32(128))
        .kv("qwen4exp.ple.head_offsets", V::ArrU32(vec![0, 10, 20]))
        .kv("qwen4exp.ple.head_vocab_sizes", V::ArrU32(vec![10, 10, 10]))
        .kv("split.no", V::U32(0))
        .kv("split.count", V::U32(3))
        .kv("split.tensors.count", V::U32(3))
        .tensor("blk.0.attn_q.weight", &[4, 4], 0)
        .build(64);
    let second = GgufBuilder::new()
        .kv("general.architecture", V::Str("qwen4exp".into()))
        .kv("qwen4exp.block_count", V::U32(41))
        .kv("qwen4exp.embedding_length", V::U32(2048))
        .kv("qwen4exp.embedding_length_per_layer_input", V::U32(128))
        .kv("qwen4exp.ple.head_offsets", V::ArrU32(vec![0, 10, 20]))
        .kv("qwen4exp.ple.head_vocab_sizes", V::ArrU32(vec![10, 10, 10]))
        .kv("split.no", V::U32(1))
        .kv("split.count", V::U32(3))
        .kv("split.tensors.count", V::U32(3))
        .tensor("blk.1.attn_q.weight", &[4, 4], 0)
        .build(64);
    write(&source.join(FIRST), &first);
    write(&source.join(SECOND), &second);
    let (h1, _) = plinth_core::hash::sha256_file(&source.join(FIRST)).unwrap();
    let (h2, _) = plinth_core::hash::sha256_file(&source.join(SECOND)).unwrap();
    let row = root.join("models/local/MixedSplit/imported");
    // The library folder keeps the first shard; the source sidecar holds the second shard beside it.
    write(&row.join(FIRST), &first);
    write(
        &root.join("models/local/MixedSplit/imported").join(plinth_runtime::library::MANIFEST_FILE),
        serde_json::to_vec(&json!({
            "schema": 1,
            "id": "local/MixedSplit",
            "family": "mixed",
            "variant": "custom",
            "name": "imported",
            "engines": [],
            "files": [
                { "path": FIRST, "role": "weights", "size": first.len(), "sha256": h1 },
                { "path": SECOND, "role": "weights", "size": second.len(), "sha256": h2 },
            ],
        }))
        .unwrap()
        .as_slice(),
    );
    write(
        &row.join(plinth_runtime::library::IMPORT_SIDECAR),
        serde_json::to_vec(&json!({
            "schema": 1,
            "source_folder": source,
            "imported_unix": 0,
            "referenced": [
                { "path": FIRST, "absolute": source.join(FIRST), "size": first.len(), "sha256": h1 },
                { "path": SECOND, "absolute": source.join(SECOND), "size": second.len(), "sha256": h2 },
            ],
        }))
        .unwrap()
        .as_slice(),
    );
    let ple_id = "local/SharedPLE/imported/Qwen4-35B-A3B-PLE-Q4.gguf";
    write(
        &root.join("models").join(ple_id),
        &ple_gguf(0x44, Some((2, 3, 3))),
    );
    let requests = vec![request(
        "ple",
        ("local/SharedPLE", PLE),
        &[("local/MixedSplit", FIRST)],
        None,
    )];
    let reports = apply_shared_bindings(&root, &requests).unwrap();
    assert_eq!(reports[0]["bound"], 1, "{reports}");

    let reopened = plinth_engines::Library::new(&root);
    let meta = ModelStore::new(&reopened).get(ROW_ID).unwrap();
    assert_eq!(meta.ple_gguf.as_deref(), Some(ple_id));
    let side = SideInputs::for_engine(EngineId::Strata);
    assert!(
        resolve_ple(&reopened, ROW_ID, &meta, None, side).is_err(),
        "the bare library first shard must not be accepted without the explicit path"
    );
    let selected = crate::real::library::resolved_ple_model_path(&root, ROW_ID)
        .expect("the verified #364 source alias resolves for the exact row");
    assert_eq!(
        std::fs::canonicalize(&selected).unwrap(),
        std::fs::canonicalize(source.join(FIRST)).unwrap()
    );
    let resolved = resolve_ple_with_model_path(&reopened, ROW_ID, &meta, None, side, Some(&selected)).unwrap();
    assert_eq!(resolved, Some(root.join("models").join(ple_id)));
}

#[test]
fn cross_role_lock_failure_writes_nothing_and_reports_reread_items() {
    use std::fs::OpenOptions;
    let fx = fixture();
    let other = "local/Other/imported/Model-Other.gguf";
    write(&fx.root.join("models").join(other), &model_gguf(9));
    let other_dir = fx.root.join("models/local/Other/imported");
    let held = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(other_dir.join(format!("{}.lock", plinth_engines::modelmeta::FILE_NAME)))
        .unwrap();
    held.try_lock().unwrap();
    let before = sources(&fx.root);
    let requests = vec![
        request("draft", DRAFT_REF, &[Q4_REF], Some("Shared MTP")),
        request("vision", VISION_REF, &[("local/Other", "Model-Other.gguf")], None),
    ];
    let err = apply_shared_bindings(&fx.root, &requests).unwrap_err();
    let coded: Value = serde_json::from_str(&err).expect("coded error JSON");
    assert_eq!(coded["code"], "settings_not_saved", "{coded}");
    let shared = &coded["params"]["shared_binding"];
    assert_eq!(shared["state"], "nothing_applied", "{shared}");
    assert_eq!(shared["reread"], true);
    assert_eq!(shared["applied"].as_array().unwrap().len(), 0, "{shared}");
    let unapplied = shared["unapplied"].as_array().unwrap();
    assert_eq!(unapplied.len(), 2, "{shared}");
    assert!(unapplied.iter().all(|m| m["reason"] == "lock_failed"), "{shared}");
    assert!(unapplied.iter().any(|m| m["role"] == "draft" && m["candidate"] == "local/Mixed" && m["file"] == "Model-Q4_K_M.gguf"), "{shared}");
    assert!(unapplied.iter().any(|m| m["role"] == "vision" && m["candidate"] == "local/Other" && m["file"] == "Model-Other.gguf"), "{shared}");
    assert!(!fx.root.join("models/local/Mixed/imported").join("plinth.model.json").exists());
    assert!(!other_dir.join("plinth.model.json").exists());
    assert_eq!(sources(&fx.root), before);
}

#[test]
fn batch_write_failure_writes_nothing_and_serializes_shared_failure() {
    let fx = fixture();
    let other = "local/Other/imported/Model-Other.gguf";
    write(&fx.root.join("models").join(other), &model_gguf(9));
    let mixed_dir = fx.root.join("models/local/Mixed/imported");
    let other_dir = fx.root.join("models/local/Other/imported");
    std::fs::create_dir_all(mixed_dir.join("plinth.model.json.tmp")).unwrap();
    std::fs::create_dir_all(other_dir.join("plinth.model.json.tmp")).unwrap();
    let before = sources(&fx.root);
    let requests = vec![
        request("draft", DRAFT_REF, &[Q4_REF], Some("Shared MTP")),
        request("vision", VISION_REF, &[("local/Other", "Model-Other.gguf")], None),
    ];
    let err = apply_shared_bindings(&fx.root, &requests).unwrap_err();
    let coded: Value = serde_json::from_str(&err).expect("coded error JSON");
    assert_eq!(coded["code"], "settings_not_saved", "{coded}");
    let shared = &coded["params"]["shared_binding"];
    assert_eq!(shared["state"], "rolled_back", "{shared}");
    assert_eq!(shared["applied"].as_array().unwrap().len(), 0, "{shared}");
    let unapplied = shared["unapplied"].as_array().unwrap();
    assert_eq!(unapplied.len(), 2, "{shared}");
    assert!(unapplied.iter().any(|m| m["reason"] == "write_failed"), "{shared}");
    assert!(unapplied.iter().any(|m| m["reason"] == "not_attempted"), "{shared}");
    assert!(!mixed_dir.join("plinth.model.json").exists());
    assert!(!other_dir.join("plinth.model.json").exists());
    assert!(mixed_dir.join("plinth.model.json.tmp").is_dir(), "the external temp-path obstacle was preserved");
    assert!(other_dir.join("plinth.model.json.tmp").is_dir(), "the external temp-path obstacle was preserved");
    assert_eq!(sources(&fx.root), before);
}

#[test]
fn parent_projector_is_an_optional_import_for_two_child_models() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("Collection");
    write(&src.join("A/Q4.gguf"), &model_gguf(4));
    write(&src.join("B/Q8.gguf"), &model_gguf(8));
    write(&src.join("mmproj-F16.gguf"), &vision_gguf(0x22));
    write(&src.join("unrelated.txt"), b"private");
    let standard = plinth_runtime::scan_import(&src).unwrap();
    assert_eq!(standard.ids(), ["local/A", "local/B"]);
    let (scan, models) = plinth_runtime::library::scan_import_with_projectors(&src).unwrap();
    assert_eq!(models, 2);
    assert_eq!(scan.candidates.len(), 3);
    let extra = scan.candidates.last().unwrap();
    assert_eq!(extra.files, ["mmproj-F16.gguf"]);
    let req = request("vision", (&extra.id, "mmproj-F16.gguf"),
        &[("local/A", "Q4.gguf"), ("local/B", "Q8.gguf")], None);
    assert!(precheck_preview(&src, &scan.candidates[..2], std::slice::from_ref(&req)).is_err());
    precheck_preview(&src, &scan.candidates, std::slice::from_ref(&req)).unwrap();
    let root = tmp.path().join("library");
    let lib = plinth_runtime::Library::open(&root).unwrap();
    let sink = plinth_runtime::progress::NullSink;
    assert!(lib.import_with_projectors(&src, std::slice::from_ref(&extra.id), false, &sink).is_err());
    let reports = lib.import_with_projectors(&src, &scan.ids(), false, &sink).unwrap();
    assert_eq!(reports.len(), 3);
    assert!(!reports[2].model_dir.join("unrelated.txt").exists());
    let result = apply_shared_bindings(&root, &[req]).unwrap();
    assert_eq!(result[0]["bound"], 2, "{result}");
    assert_eq!(std::fs::read(src.join("mmproj-F16.gguf")).unwrap(), vision_gguf(0x22));
    assert!(check_rel_file("target", "a-00002-of-00002.gguf").is_err());
    assert!(check_rel_file("target", "a-00001-of-00002.gguf").is_ok());
}

#[test]
fn an_open_settings_writer_has_a_visible_location_after_confirmation() {
    use std::io::Write;
    let fx = fixture();
    let path = fx.root.join("models/local/Mixed/imported/plinth.model.json");
    write(&path, br#"{"schema":1,"models":{}}"#);
    let mut writer = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    let result = apply_shared_bindings(&fx.root, &[request("vision", VISION_REF, &[Q4_REF], None)]);
    let late = br#"{"schema":1,"models":{"other.gguf":{"auto_load":"deny"}}}"#;
    writer.write_all(late).unwrap();
    writer.sync_all().unwrap();
    drop(writer);
    #[cfg(windows)]
    {
        let error: Value = serde_json::from_str(&result.unwrap_err()).unwrap();
        assert_eq!(error["code"], "settings_not_saved");
        let detail = error["params"]["detail"].as_str().unwrap();
        let (location, _) = detail.strip_prefix("cannot exclude writers at ").unwrap().split_once(": ").unwrap();
        let reported = Path::new(location);
        assert_eq!(reported.canonicalize().unwrap(), path.canonicalize().unwrap());
        assert_eq!(error["params"]["shared_binding"]["applied"], json!([]));
        assert_eq!(std::fs::read(reported).unwrap(), late);
    }
    #[cfg(not(windows))]
    {
        let receipt = result.unwrap();
        let kept = receipt[0]["recovery_files"][0].as_str().unwrap();
        assert_eq!(std::fs::read(kept).unwrap(), late);
        assert_eq!(receipt[0]["bound"], 1);
    }
}

#[test]
fn reopened_import_preserves_pending_batch_and_new_choice_even_on_noop() {
    let fx = fixture();
    apply_shared_bindings(&fx.root, &all_requests(None)).unwrap();
    let lib = plinth_runtime::Library::open(&fx.root).unwrap();
    let dir = fx.root.join("models/local/Mixed/imported");
    let target = dir.join("plinth.model.json");
    let choice = std::fs::read(&target).unwrap();
    let legacy = dir.join(".plinth-stage-unknown");
    write(&legacy, b"unrelated");
    check_import_recovery(&lib, Q4_REF.0).unwrap();
    let root = dir.join(".plinth-binding-synthetic");
    let original = root.join("original/plinth.model.json");
    write(&original, b"old");
    write(&root.join("pending"), b"");
    check_import_recovery(&lib, VISION_REF.0).unwrap();
    for error in [
        check_import_recovery(&lib, Q4_REF.0).unwrap_err(),
        apply_shared_bindings(&fx.root, &all_requests(None)).unwrap_err(),
    ] {
        assert!(error.contains(".plinth-binding-synthetic"), "{error}");
    }
    assert_eq!(std::fs::read(target).unwrap(), choice);
    assert_eq!(std::fs::read(original).unwrap(), b"old");
    assert_eq!(std::fs::read(legacy).unwrap(), b"unrelated");
    assert!(root.join("pending").is_file());
}

#[test]
fn preview_marks_binding_eligibility_with_shared_shard_rule() {
    let temp = tempfile::tempdir().unwrap();
    let src = temp.path().join("scan");
    let names = [
        "Model-00001-of-00002.gguf",
        "Model-00002-of-00002.gguf",
        "Model-00001-of-00002 (1).gguf",
        "Model-00002-of-00002 (1).gguf",
    ];
    for name in names {
        write(&src.join(name), &model_gguf(4));
    }
    write(&src.join("mmproj-F16.gguf"), &vision_gguf(0x22));
    let scan = plinth_runtime::scan_import(&src).unwrap();
    assert_eq!(scan.candidates.len(), 1);
    let preview = crate::real::library::candidates_json_at(&scan.candidates, &src);
    let files = preview[0]["files"].as_array().unwrap();
    let bindable = |name: &str| {
        files
            .iter()
            .find(|f| f["name"] == name)
            .and_then(|f| f["bindable"].as_bool())
    };
    assert_eq!(bindable("Model-00001-of-00002.gguf"), Some(true));
    assert_eq!(bindable("Model-00001-of-00002 (1).gguf"), Some(true));
    assert_eq!(bindable("Model-00002-of-00002.gguf"), Some(false));
    assert_eq!(bindable("Model-00002-of-00002 (1).gguf"), Some(false), "renamed later shard must not be offered");
    assert_eq!(bindable("mmproj-F16.gguf"), Some(true));

    assert!(check_rel_file("target", "Model-00002-of-00002 (1).gguf").is_err());
    assert!(check_rel_file("target", "Model-00001-of-00002 (1).gguf").is_ok());
}
