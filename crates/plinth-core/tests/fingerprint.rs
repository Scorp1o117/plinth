mod common;

use std::fs;
use std::path::PathBuf;

use common::*;
use plinth_core::fingerprint::{
    check, write_stamp, Change, Inputs, SourceInput, Stamp, Status, STAMP_FILE,
};
use plinth_core::manifest::{ManifestFile, Role};
use plinth_core::Error;

fn h(c: char) -> String {
    c.to_string().repeat(64)
}

fn base() -> Inputs {
    Inputs {
        engine_id: "basalt".into(),
        engine_version: "v0.6.2".into(),
        format_version: 1,
        prep_flags: vec!["--no-vision".into(), "--compat-bf16".into()],
        sources: vec![
            SourceInput::new("weights:b.gguf", h('b')),
            SourceInput::new("weights:a.gguf", h('a')),
        ],
    }
}

/// A directory holding one artifact and a stamp for `base()`.
fn stamped() -> (Scratch, PathBuf) {
    let s = Scratch::new();
    let dir = s.tmp.path().join("derived");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("model.basalt"), b"0123456789").unwrap();
    write_stamp(&dir, &base(), &[PathBuf::from("model.basalt")]).unwrap();
    (s, dir)
}

fn stale_changes(dir: &std::path::Path, expected: &Inputs) -> Vec<Change> {
    match check(dir, expected).unwrap() {
        Status::Stale { changes } => {
            assert!(!changes.is_empty());
            changes
        }
        other => panic!("expected Stale, got {other:?}"),
    }
}

// ------------------------------------------------------------------ formula

#[test]
fn canonical_json_and_fingerprint_are_pinned() {
    let json = String::from_utf8(base().canonical_json().unwrap()).unwrap();
    assert_eq!(
        json,
        format!(
            "{{\"engine_id\":\"basalt\",\"engine_version\":\"v0.6.2\",\"format_version\":1,\
             \"prep_flags\":[\"--compat-bf16\",\"--no-vision\"],\
             \"sources\":[{{\"role\":\"weights:a.gguf\",\"sha256\":\"{}\"}},\
             {{\"role\":\"weights:b.gguf\",\"sha256\":\"{}\"}}]}}",
            h('a'),
            h('b')
        )
    );
    // Independently computed SHA-256 of the JSON above.
    assert_eq!(
        base().fingerprint().unwrap(),
        "8131bcd063515ba575cb6dea4fd24bf2397738257f7f4e36f0d8ab0f4d47fc78"
    );
}

#[test]
fn order_of_flags_and_sources_does_not_matter() {
    let mut other = base();
    other.prep_flags.reverse();
    other.sources.reverse();
    assert_eq!(other.fingerprint().unwrap(), base().fingerprint().unwrap());
}

#[test]
fn every_input_changes_the_fingerprint() {
    let fp = base().fingerprint().unwrap();
    let mut variants = Vec::new();
    let mut v = base();
    v.format_version = 2;
    variants.push(v);
    let mut v = base();
    v.engine_id = "strata".into();
    variants.push(v);
    let mut v = base();
    v.engine_version = "v0.7.0".into();
    variants.push(v);
    let mut v = base();
    v.prep_flags.push("--no-draft".into());
    variants.push(v);
    let mut v = base();
    v.prep_flags.pop();
    variants.push(v);
    let mut v = base();
    v.sources[0].sha256 = h('c');
    variants.push(v);
    let mut v = base();
    v.sources.push(SourceInput::new("tool:convert.py", h('d')));
    variants.push(v);
    let mut v = base();
    v.sources.pop();
    variants.push(v);
    let mut v = base();
    v.sources[0].role = "weights:z.gguf".into();
    variants.push(v);

    let mut seen = std::collections::BTreeSet::new();
    for v in variants {
        let f = v.fingerprint().unwrap();
        assert_ne!(f, fp);
        assert!(seen.insert(f), "two different inputs produced the same fingerprint");
    }
}

#[test]
fn invalid_inputs_are_rejected() {
    let mut v = base();
    v.sources.push(SourceInput::new("weights:a.gguf", h('c')));
    assert!(matches!(v.fingerprint(), Err(Error::InvalidInputs(_))));
    let mut v = base();
    v.sources[0].sha256 = "short".into();
    assert!(matches!(v.fingerprint(), Err(Error::InvalidInputs(_))));
    let mut v = base();
    v.engine_id = " ".into();
    assert!(matches!(v.fingerprint(), Err(Error::InvalidInputs(_))));
}

#[test]
fn manifest_files_become_sources_labelled_by_role_and_path() {
    let f = ManifestFile {
        path: "UD-Q4_K_XL/m-00001-of-00002.gguf".into(),
        role: Role::Weights,
        size: 1,
        sha256: h('a'),
        shared: false,
    };
    let s = SourceInput::from_manifest(&f);
    assert_eq!(s.role, "weights:UD-Q4_K_XL/m-00001-of-00002.gguf");
    assert_eq!(s.sha256, h('a'));
}

// -------------------------------------------------------------------- check

#[test]
fn no_stamp_is_missing_and_not_usable() {
    let s = Scratch::new();
    let st = check(s.tmp.path(), &base()).unwrap();
    assert_eq!(st, Status::Missing);
    assert!(!st.usable());
}

#[test]
fn matching_inputs_are_fresh_even_when_reordered() {
    let (_s, dir) = stamped();
    let mut expected = base();
    expected.sources.reverse();
    expected.prep_flags.reverse();
    let st = check(&dir, &expected).unwrap();
    assert_eq!(st, Status::Fresh { fingerprint: base().fingerprint().unwrap() });
    assert!(st.usable());
}

#[test]
fn stamp_file_has_the_documented_content() {
    let (_s, dir) = stamped();
    let stamp: Stamp = serde_json::from_slice(&fs::read(dir.join(STAMP_FILE)).unwrap()).unwrap();
    assert_eq!(stamp.fingerprint, base().fingerprint().unwrap());
    assert_eq!(stamp.inputs.prep_flags, ["--compat-bf16", "--no-vision"]);
    assert_eq!(stamp.artifacts.len(), 1);
    assert_eq!(stamp.artifacts[0].size, 10);
    assert!(!dir.join("build_stamp.json.tmp").exists());
}

#[test]
fn stale_when_format_version_changes() {
    let (_s, dir) = stamped();
    let mut e = base();
    e.format_version = 2;
    assert_eq!(stale_changes(&dir, &e), vec![Change::FormatVersion { old: 1, new: 2 }]);
}

#[test]
fn stale_when_engine_id_changes() {
    let (_s, dir) = stamped();
    let mut e = base();
    e.engine_id = "strata".into();
    assert_eq!(
        stale_changes(&dir, &e),
        vec![Change::EngineId { old: "basalt".into(), new: "strata".into() }]
    );
}

#[test]
fn stale_when_engine_version_changes() {
    let (_s, dir) = stamped();
    let mut e = base();
    e.engine_version = "v0.7.0".into();
    assert_eq!(
        stale_changes(&dir, &e),
        vec![Change::EngineVersion { old: "v0.6.2".into(), new: "v0.7.0".into() }]
    );
}

#[test]
fn stale_when_prep_flags_change() {
    let (_s, dir) = stamped();
    let mut e = base();
    e.prep_flags.push("--no-draft".into());
    let c = stale_changes(&dir, &e);
    assert_eq!(c.len(), 1);
    match &c[0] {
        Change::PrepFlags { old, new } => {
            assert_eq!(old, &["--compat-bf16", "--no-vision"]);
            assert_eq!(new, &["--compat-bf16", "--no-draft", "--no-vision"]);
        }
        other => panic!("{other:?}"),
    }
}

/// Basalt's vision tower is a converter input: the flag that asks the converter for it is part of the identity, and so is the
/// projector's own content. A pack converted with the tower is therefore another pack than the text-only one Plinth made before
/// (`crates/plinth-engines/src/basalt/mod.rs::prep_flags_for`), and neither stamp is reused for the other.
#[test]
fn a_pack_converted_with_the_vision_tower_is_not_the_pack_converted_without_it() {
    let (_s, dir) = stamped();
    let mut with_tower = base();
    with_tower.prep_flags = vec!["--mmproj".into(), "--compat-bf16".into()];
    let c = stale_changes(&dir, &with_tower);
    assert_eq!(c.len(), 1, "the only difference is the flag that puts the tower in: {c:?}");
    match &c[0] {
        Change::PrepFlags { old, new } => {
            assert_eq!(old, &["--compat-bf16", "--no-vision"]);
            assert_eq!(new, &["--compat-bf16", "--mmproj"]);
        }
        other => panic!("{other:?}"),
    }
    // the projector is named by its content: two projectors are two packs, and the same file under another path is one pack
    let mut other_tower = with_tower.clone();
    other_tower.sources.push(SourceInput::new("vision:projector", h('f')));
    assert_ne!(with_tower.fingerprint().unwrap(), other_tower.fingerprint().unwrap());
    let mut sorted = other_tower.clone();
    sorted.prep_flags.reverse();
    assert_eq!(sorted.fingerprint().unwrap(), other_tower.fingerprint().unwrap(), "the flag order is not part of it");
}

#[test]
fn stale_names_the_source_whose_hash_changed() {
    let (_s, dir) = stamped();
    let mut e = base();
    e.sources[0].sha256 = h('c'); // weights:b.gguf
    assert_eq!(
        stale_changes(&dir, &e),
        vec![Change::SourceChanged { role: "weights:b.gguf".into(), old: h('b'), new: h('c') }]
    );
}

#[test]
fn stale_when_a_source_is_added_or_removed() {
    let (_s, dir) = stamped();
    let mut added = base();
    added.sources.push(SourceInput::new("tool:convert.py", h('d')));
    assert_eq!(
        stale_changes(&dir, &added),
        vec![Change::SourceAdded { role: "tool:convert.py".into(), new: h('d') }]
    );

    let mut removed = base();
    removed.sources.retain(|s| s.role != "weights:a.gguf");
    assert_eq!(
        stale_changes(&dir, &removed),
        vec![Change::SourceRemoved { role: "weights:a.gguf".into(), old: h('a') }]
    );
}

#[test]
fn several_changes_are_all_reported() {
    let (_s, dir) = stamped();
    let mut e = base();
    e.engine_version = "v9".into();
    e.sources[1].sha256 = h('e'); // weights:a.gguf
    let c = stale_changes(&dir, &e);
    assert_eq!(c.len(), 2);
    assert!(c.iter().any(|x| matches!(x, Change::EngineVersion { .. })));
    assert!(c.iter().any(|x| matches!(x, Change::SourceChanged { role, .. } if role == "weights:a.gguf")));
}

#[test]
fn stale_when_the_artifact_is_missing_or_resized() {
    let (_s, dir) = stamped();
    fs::write(dir.join("model.basalt"), b"short").unwrap();
    assert_eq!(
        stale_changes(&dir, &base()),
        vec![Change::ArtifactSizeChanged { path: "model.basalt".into(), old: 10, new: 5 }]
    );
    fs::remove_file(dir.join("model.basalt")).unwrap();
    assert_eq!(
        stale_changes(&dir, &base()),
        vec![Change::ArtifactMissing { path: "model.basalt".into() }]
    );
}

#[test]
fn artifacts_may_live_elsewhere_by_absolute_path() {
    let s = Scratch::new();
    let pack = s.write_src("elsewhere/model.basalt", b"abc");
    let dir = s.tmp.path().join("stamps");
    write_stamp(&dir, &base(), &[pack.clone()]).unwrap();
    assert!(check(&dir, &base()).unwrap().usable());
    fs::remove_file(&pack).unwrap();
    assert!(!check(&dir, &base()).unwrap().usable());
}

#[test]
fn a_stamp_cannot_be_written_for_a_missing_artifact() {
    let s = Scratch::new();
    let err = write_stamp(s.tmp.path(), &base(), &[PathBuf::from("nope.basalt")]).unwrap_err();
    assert!(matches!(err, Error::Io { .. }));
    assert!(!s.tmp.path().join(STAMP_FILE).exists());
}

#[test]
fn damaged_stamps_are_never_usable() {
    let (_s, dir) = stamped();
    let path = dir.join(STAMP_FILE);
    let good = fs::read_to_string(&path).unwrap();

    // Garbage.
    fs::write(&path, b"{ not json").unwrap();
    let c = stale_changes(&dir, &base());
    assert!(matches!(c[0], Change::StampUnreadable { .. }));

    // Empty file.
    fs::write(&path, b"").unwrap();
    assert!(!check(&dir, &base()).unwrap().usable());

    // Fingerprint edited to the expected value while the recorded inputs say otherwise.
    let mut stamp: Stamp = serde_json::from_str(&good).unwrap();
    stamp.inputs.engine_version = "v0.0.1".into();
    fs::write(&path, serde_json::to_vec(&stamp).unwrap()).unwrap();
    let c = stale_changes(&dir, &base());
    assert!(c.contains(&Change::StampInconsistent));
    assert!(c.iter().any(|x| matches!(x, Change::EngineVersion { .. })));

    // Fingerprint field edited alone.
    let mut stamp: Stamp = serde_json::from_str(&good).unwrap();
    stamp.fingerprint = h('0');
    fs::write(&path, serde_json::to_vec(&stamp).unwrap()).unwrap();
    assert_eq!(stale_changes(&dir, &base()), vec![Change::StampInconsistent]);

    // Unknown stamp version.
    let mut stamp: Stamp = serde_json::from_str(&good).unwrap();
    stamp.stamp_version = 99;
    fs::write(&path, serde_json::to_vec(&stamp).unwrap()).unwrap();
    assert_eq!(stale_changes(&dir, &base()), vec![Change::StampUnsupported { version: 99 }]);

    // Restoring the good stamp makes it fresh again.
    fs::write(&path, good).unwrap();
    assert!(check(&dir, &base()).unwrap().usable());
}

#[test]
fn invalid_expected_inputs_are_an_error_not_a_status() {
    let (_s, dir) = stamped();
    let mut e = base();
    e.sources[0].sha256 = "nope".into();
    assert!(matches!(check(&dir, &e), Err(Error::InvalidInputs(_))));
}

#[test]
fn stale_and_missing_are_not_usable() {
    assert!(!Status::Missing.usable());
    assert!(!Status::Stale { changes: vec![Change::StampInconsistent] }.usable());
    assert!(Status::Fresh { fingerprint: h('a') }.usable());
}

#[test]
fn rewriting_the_stamp_after_a_rebuild_makes_it_fresh() {
    let (_s, dir) = stamped();
    let mut e = base();
    e.sources[0].sha256 = h('c');
    assert!(!check(&dir, &e).unwrap().usable());
    write_stamp(&dir, &e, &[PathBuf::from("model.basalt")]).unwrap();
    assert!(check(&dir, &e).unwrap().usable());
    assert!(!check(&dir, &base()).unwrap().usable());
}
