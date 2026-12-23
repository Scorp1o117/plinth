use super::*;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

const MANIFEST_NAME: &str = "Inkling-2-Mini-SQ-10-abliterated.strata";

fn pack_from_compressed(compressed: &[u8], wide: bool) -> Vec<u8> {
    let offset = if wide { 16384 } else { 4096 };
    let base = if wide { 32 } else { 16 };
    let mut data = vec![0u8; offset];
    data[..8].copy_from_slice(b"STRATA\0\x01");
    for index in 0..6usize {
        let id = base + 64 * index + 48;
        data[id..id + 4].copy_from_slice(&(index as u32).to_le_bytes());
    }
    data[base..base + 8].copy_from_slice(&(offset as u64).to_le_bytes());
    data[base + 8..base + 16].copy_from_slice(&(compressed.len() as u64).to_le_bytes());
    data[base + 16..base + 48].copy_from_slice(&Sha256::digest(compressed));
    data.extend_from_slice(compressed);
    data
}

fn fixture_bytes(manifest: &Value, wide: bool) -> Vec<u8> {
    let compressed = zstd::encode_all(manifest.to_string().as_bytes(), 1).unwrap();
    pack_from_compressed(&compressed, wide)
}

fn write_pack(dir: &Path, name: &str, manifest: &Value, wide: bool) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, fixture_bytes(manifest, wide)).unwrap();
    path
}

fn write_json(dir: &Path, name: &str, value: &Value) {
    fs::create_dir_all(dir).unwrap();
    fs::write(dir.join(name), serde_json::to_vec(value).unwrap()).unwrap();
}

fn write_text(dir: &Path, name: &str, text: &str) {
    fs::create_dir_all(dir).unwrap();
    fs::write(dir.join(name), text.as_bytes()).unwrap();
}

/// The same minimal five-file o200k tokenizer as the reused synthetic fixture set.
fn write_o200k(dir: &Path) {
    write_json(
        dir,
        "tokenizer.json",
        &json!({
            "model": "gpt2",
            "pre": "o200k",
            "vocab_size": 2,
            "n_merges": 1,
            "special_ids": {"bos": 200028, "eos": 200006, "pad": 199999},
            "add_bos_token": false,
        }),
    );
    write_json(dir, "vocab.json", &json!({"a": 0, "b": 1}));
    write_json(dir, "token_type.json", &json!([1, 1]));
    write_text(dir, "merges.txt", "a b\n");
    write_text(dir, "chat_template.jinja", "{{ messages }}\n");
}

fn inkling_preview(pack: &Path, tokenizer: Option<&Path>) -> InklingPreparationPreview {
    match inkling_preparation_preview(pack, tokenizer).unwrap() {
        InklingPreparationLookup::Inkling(preview) => preview,
        other => panic!("expected an Inkling preview, got {other:?}"),
    }
}

#[test]
fn unknown_and_conflicting_manifests_are_explicit_and_never_guessed() {
    let t = tempfile::tempdir().unwrap();
    let tok = t.path().join(INKLING_TOKENIZER_DIR);
    write_o200k(&tok);

    let unknowns = [
        json!({}),
        json!({
            "arch": "future_arch",
            "strata_family": "mystery",
            "model_type": "new_model",
            "config": {
                "model_type": "unknown_text",
                "text_config": {"model_type": "unknown_vl"},
                "architectures": ["FutureModel"],
            },
        }),
        // A bare `qwen4exp` is not one of the accepted Qwen4 or Inkling tokens.
        json!({"arch": "qwen4exp"}),
    ];
    for manifest in unknowns {
        let path = write_pack(t.path(), MANIFEST_NAME, &manifest, false);
        assert_eq!(inspect_pack_manifest(&path).unwrap().family, FamilyEvidence::Unknown);
        assert_eq!(inkling_preparation_preview(&path, None).unwrap(), InklingPreparationLookup::UnknownFamily);
        assert_eq!(
            inkling_preparation_preview(&path, Some(&tok)).unwrap(),
            InklingPreparationLookup::UnknownFamily
        );
    }

    let conflicts = [
        json!({"arch": "hy4", "model_type": "inkling"}),
        json!({"strata_family": "inkling-2-mini", "config": {"model_type": "qwen4_moe"}}),
        json!({"arch": "ling32", "model_type": "hy4"}),
    ];
    for manifest in conflicts {
        let path = write_pack(t.path(), "Qwen4-35B-A3B-Compact.strata", &manifest, false);
        assert_eq!(inspect_pack_manifest(&path).unwrap().family, FamilyEvidence::Conflict);
        assert_eq!(
            inkling_preparation_preview(&path, Some(&tok)).unwrap(),
            InklingPreparationLookup::ConflictingFamily
        );
    }
}

#[test]
fn non_target_packages_stay_other_known_families_or_are_refused() {
    let t = tempfile::tempdir().unwrap();
    let tok = t.path().join(INKLING_TOKENIZER_DIR);
    write_o200k(&tok);

    let other_families = [
        (json!({"arch": "qwen4_moe", "strata_family": "qwen4-35b-a3b"}), PackFamily::Q4Lite),
        (
            json!({"arch": "hy4", "config": {"text_config": {"model_type": "hunyuan_v4"}}}),
            PackFamily::Hy4,
        ),
        (json!({"strata_family": "ling-3.2-air"}), PackFamily::Ling32),
        (json!({"model_type": "nemochonk"}), PackFamily::NemoChonk),
    ];
    for (manifest, expected) in other_families {
        for name in ["Qwen4-35B-A3B-Compact.strata", MANIFEST_NAME] {
            let path = write_pack(t.path(), name, &manifest, false);
            assert_eq!(inspect_pack_manifest(&path).unwrap().family, FamilyEvidence::Known(expected));
            assert_eq!(
                inkling_preparation_preview(&path, Some(&tok)).unwrap(),
                InklingPreparationLookup::OtherKnownFamily(expected)
            );
            assert_eq!(
                inkling_preparation_preview(&path, None).unwrap(),
                InklingPreparationLookup::OtherKnownFamily(expected)
            );
        }
    }

    // A non-Strata file is refused structurally; its name never routes it into the preview.
    let not_strata = t.path().join("Inkling-2-Mini-SQ-10-abliterated.gguf");
    fs::write(&not_strata, b"GGUF\x03\x00\x00\x00").unwrap();
    assert_eq!(inspect_pack_manifest(&not_strata), Err(PreviewError::ShortHeader));
    fs::write(&not_strata, vec![0u8; 4096]).unwrap();
    assert_eq!(inspect_pack_manifest(&not_strata), Err(PreviewError::BadMagic));
}

#[test]
fn inkling_manifest_fields_and_16k_layout_are_recognized() {
    let t = tempfile::tempdir().unwrap();
    let tok = t.path().join(INKLING_TOKENIZER_DIR);
    write_o200k(&tok);
    let fields = [
        json!({"arch": "inkling2_loop"}),
        json!({"strata_family": "inkling-2-mini"}),
        json!({"model_type": "inkling-2-mini"}),
        json!({"config": {"model_type": "inkling2_loop"}}),
        json!({"config": {"text_config": {"model_type": "inkling2_loop"}}}),
        json!({"config": {"architectures": ["Inkling2ForCausalLM"]}}),
    ];
    for manifest in fields {
        let path = write_pack(t.path(), "Qwen4-35B-A3B-Compact.strata", &manifest, false);
        assert_eq!(inspect_pack_manifest(&path).unwrap().family, FamilyEvidence::Known(PackFamily::Inkling2));
        let preview = inkling_preview(&path, None);
        assert_eq!(preview.layout, ManifestLayout::Paged4K);
        assert!(preview.tokenizer_ready);
    }

    let path = write_pack(t.path(), "Qwen4-35B-A3B-Compact.strata", &json!({"arch": "inkling2_loop"}), true);
    let manifest = inspect_pack_manifest(&path).unwrap();
    assert_eq!(manifest.layout, ManifestLayout::Paged16K);
    assert_eq!(manifest.family, FamilyEvidence::Known(PackFamily::Inkling2));
    let preview = inkling_preview(&path, None);
    assert_eq!(preview.layout, ManifestLayout::Paged16K);
    assert!(preview.tokenizer_ready);
}

#[test]
fn inkling_preview_requires_the_five_o200k_files_and_is_read_only() {
    let t = tempfile::tempdir().unwrap();
    let manifest = json!({
        "arch": "inkling2_loop",
        "strata_family": "inkling-2-mini",
        "model_type": "inkling2_loop",
        "config": {
            "model_type": "inkling2_loop",
            "text_config": {"model_type": "inkling2_loop"},
            "architectures": ["Inkling2ForCausalLM"],
        },
        "name": "Inkling-2-Mini-SQ-10",
        "tokenizer_json": "{\"pre\":\"o200k\"}",
        "chat_template": "{{ messages }}",
    });
    let pack = write_pack(t.path(), "Qwen4-35B-A3B-Compact.strata", &manifest, false);
    let tok = t.path().join(INKLING_TOKENIZER_DIR);
    write_o200k(&tok);

    let files = [
        pack.clone(),
        tok.join("tokenizer.json"),
        tok.join("vocab.json"),
        tok.join("token_type.json"),
        tok.join("merges.txt"),
        tok.join("chat_template.jinja"),
    ];
    let before: Vec<Vec<u8>> = files.iter().map(|p| fs::read(p).unwrap()).collect();
    let manifest_sha = inspect_pack_manifest(&pack).unwrap().manifest_sha256;
    let preview = inkling_preview(&pack, None);
    assert_eq!(preview.pack, pack);
    assert_eq!(preview.layout, ManifestLayout::Paged4K);
    assert_eq!(preview.manifest_sha256, manifest_sha);
    assert_eq!(preview.tokenizer_dir, tok);
    assert_eq!(preview.tokenizer, TokenizerPreview::Ready { dir: tok.clone() });
    assert_eq!(preview.tokenizer.dir(), tok.as_path());
    assert!(preview.tokenizer_ready);
    assert!(!preview.launch_wired);
    assert_eq!(preview.launch_wired, INKLING_LAUNCH_WIRED);
    assert!(preview.embedded_tokenizer && preview.embedded_chat_template);
    assert_eq!(preview.warnings.len(), 1);
    assert!(preview.warnings[0].contains("embedded tokenizer data"));
    assert!(preview.steps[0].contains("Inkling 2"));
    assert!(preview.steps.iter().any(|step| step.contains("Qwen4 PLE") && step.contains("five pre-exported o200k")));
    assert!(preview.steps.last().unwrap().contains("Preview only"));
    let after: Vec<Vec<u8>> = files.iter().map(|p| fs::read(p).unwrap()).collect();
    assert_eq!(before, after, "preview must not change the pack or tokenizer files");
    let mut names: Vec<String> = fs::read_dir(t.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, vec!["Qwen4-35B-A3B-Compact.strata".to_string(), "strata-tokenizer".to_string()]);

    let explicit = t.path().join("explicit-o200k");
    write_o200k(&explicit);
    let preview = inkling_preview(&pack, Some(&explicit));
    assert_eq!(preview.tokenizer_dir, explicit);
    assert!(preview.tokenizer_ready);
}

#[test]
fn missing_o200k_files_are_reported_exactly() {
    let t = tempfile::tempdir().unwrap();
    let pack = write_pack(t.path(), MANIFEST_NAME, &json!({"arch": "inkling2_loop"}), false);

    let preview = inkling_preview(&pack, None);
    assert_eq!(
        preview.tokenizer,
        TokenizerPreview::Missing {
            dir: t.path().join(INKLING_TOKENIZER_DIR),
            missing: O200K_FILES.to_vec(),
        }
    );
    assert!(!preview.tokenizer_ready);
    assert!(preview.steps.iter().any(|step| step.contains("missing") && step.contains("token_type.json")));

    for name in O200K_FILES {
        let dir = tempfile::tempdir().unwrap();
        let tok = dir.path().join("tok");
        write_o200k(&tok);
        fs::remove_file(tok.join(name)).unwrap();
        let preview = inkling_preview(&pack, Some(&tok));
        assert_eq!(preview.tokenizer, TokenizerPreview::Missing { dir: tok.clone(), missing: vec![name] }, "missing {name}");
        assert!(!preview.tokenizer_ready);
        assert_eq!(preview.tokenizer.dir(), tok.as_path());
    }
}

#[test]
fn invalid_o200k_files_are_rejected_without_claiming_ready() {
    let t = tempfile::tempdir().unwrap();
    let pack = write_pack(t.path(), MANIFEST_NAME, &json!({"arch": "inkling2_loop"}), false);
    let cases: [(&str, fn(&Path)); 13] = [
        (
            "tokenizer belongs to a different family",
            |dir| write_json(dir, "tokenizer.json", &json!({"model": "gpt2", "pre": "qwen35", "vocab_size": 2, "n_merges": 1})),
        ),
        (
            "tokenizer belongs to a different family",
            |dir| write_json(dir, "tokenizer.json", &json!({"model": "bpe", "pre": "o200k", "vocab_size": 2, "n_merges": 1})),
        ),
        (
            "invalid vocabulary size",
            |dir| write_json(dir, "tokenizer.json", &json!({"model": "gpt2", "pre": "o200k", "vocab_size": 0, "n_merges": 1})),
        ),
        (
            "duplicate vocabulary id",
            |dir| write_json(dir, "vocab.json", &json!({"a": 0, "b": 0})),
        ),
        (
            "wrong vocabulary size",
            |dir| write_json(dir, "vocab.json", &json!({"a": 0})),
        ),
        (
            "bad vocabulary id",
            |dir| write_json(dir, "vocab.json", &json!({"a": 0, "b": 2})),
        ),
        (
            "invalid token types",
            |dir| write_json(dir, "token_type.json", &json!([1, "x"])),
        ),
        (
            "incomplete tokenizer merges",
            |dir| write_json(dir, "tokenizer.json", &json!({"model": "gpt2", "pre": "o200k", "vocab_size": 2, "n_merges": 2})),
        ),
        (
            "invalid tokenizer JSON",
            |dir| write_text(dir, "tokenizer.json", "not json"),
        ),
        (
            "invalid merges",
            |dir| {
                fs::write(dir.join("merges.txt"), [0xff, 0xfe]).unwrap();
            },
        ),
        (
            "missing or empty selected input",
            |dir| write_text(dir, "chat_template.jinja", ""),
        ),
        (
            "missing or empty selected input",
            |dir| write_text(dir, "tokenizer.json", ""),
        ),
        (
            "missing or empty selected input",
            |dir| write_text(dir, "vocab.json", ""),
        ),
    ];
    for (reason, edit) in cases {
        let dir = tempfile::tempdir().unwrap();
        let tok = dir.path().join("tok");
        write_o200k(&tok);
        edit(&tok);
        let preview = inkling_preview(&pack, Some(&tok));
        match &preview.tokenizer {
            TokenizerPreview::Invalid { dir: actual_dir, reason: actual_reason } => {
                assert_eq!(actual_dir, &tok);
                assert_eq!(*actual_reason, reason);
            }
            other => panic!("expected Invalid({reason:?}), got {other:?}"),
        }
        assert!(!preview.tokenizer_ready, "case {reason}");
    }

    let dir = tempfile::tempdir().unwrap();
    let not_a_dir = dir.path().join("tok");
    fs::write(&not_a_dir, b"not a directory").unwrap();
    let preview = inkling_preview(&pack, Some(&not_a_dir));
    assert_eq!(
        preview.tokenizer,
        TokenizerPreview::Invalid { dir: not_a_dir, reason: "tokenizer path is not a directory" }
    );
    assert!(!preview.tokenizer_ready);
}

#[test]
fn manifest_bounds_and_structure_failures_are_rejected() {
    let t = tempfile::tempdir().unwrap();
    let manifest = json!({"arch": "inkling2_loop"});
    let raw_len = manifest.to_string().len() as u64;
    let path = write_pack(t.path(), MANIFEST_NAME, &manifest, false);
    assert_eq!(inspect_pack_manifest_with_limit(&path, raw_len).unwrap().family, FamilyEvidence::Known(PackFamily::Inkling2));
    assert_eq!(inspect_pack_manifest_with_limit(&path, raw_len - 1), Err(PreviewError::OversizedManifest));
    assert_eq!(inspect_pack_manifest_with_limit(&path, 0), Err(PreviewError::OversizedManifest));
    assert_eq!(inspect_pack_manifest(&path).unwrap().family, FamilyEvidence::Known(PackFamily::Inkling2));

    let good = fs::read(&path).unwrap();
    let write_corrupt = |name: &str, bytes: &[u8]| {
        let p = t.path().join(name);
        fs::write(&p, bytes).unwrap();
        p
    };
    let mut bad_magic = good.clone();
    bad_magic[0] ^= 0xff;
    assert_eq!(inspect_pack_manifest(&write_corrupt("bad-magic.strata", &bad_magic)), Err(PreviewError::BadMagic));
    assert_eq!(inspect_pack_manifest(&write_corrupt("short.strata", &good[..4000])), Err(PreviewError::ShortHeader));
    let mut bad_digest = good.clone();
    let last = bad_digest.len() - 1;
    bad_digest[last] ^= 0x01;
    assert_eq!(
        inspect_pack_manifest(&write_corrupt("bad-digest.strata", &bad_digest)),
        Err(PreviewError::SectionZeroDigestMismatch)
    );
    let mut bad_id = good.clone();
    bad_id[16 + 48] = 9;
    assert_eq!(
        inspect_pack_manifest(&write_corrupt("bad-id.strata", &bad_id)),
        Err(PreviewError::InvalidSections)
    );

    let mut bad_id_wide = fixture_bytes(&json!({"arch": "inkling2_loop"}), true);
    bad_id_wide[32 + 48] = 9;
    assert_eq!(
        inspect_pack_manifest(&write_corrupt("bad-id-wide.strata", &bad_id_wide)),
        Err(PreviewError::InvalidSections)
    );

    let bad_frame = pack_from_compressed(b"not a zstd frame", false);
    assert!(matches!(
        inspect_pack_manifest(&write_corrupt("bad-frame.strata", &bad_frame)),
        Err(PreviewError::BadManifestFrame | PreviewError::BadCompressedManifest)
    ));
    let invalid_json = pack_from_compressed(&zstd::encode_all(&b"not json"[..], 1).unwrap(), false);
    assert_eq!(
        inspect_pack_manifest(&write_corrupt("invalid-json.strata", &invalid_json)),
        Err(PreviewError::InvalidManifestJson)
    );
    let not_object = pack_from_compressed(&zstd::encode_all(&b"[]"[..], 1).unwrap(), false);
    assert_eq!(
        inspect_pack_manifest(&write_corrupt("not-object.strata", &not_object)),
        Err(PreviewError::ManifestNotObject)
    );

    assert_eq!(inspect_pack_manifest(Path::new("relative.strata")), Err(PreviewError::InvalidPath));
    let parent = t.path().join("a").join("..").join("parent.strata");
    assert_eq!(inspect_pack_manifest(&parent), Err(PreviewError::InvalidPath));
    let valid = write_pack(t.path(), MANIFEST_NAME, &manifest, false);
    assert_eq!(
        inkling_preparation_preview(&valid, Some(Path::new("relative-tokenizer"))),
        Err(PreviewError::InvalidPath)
    );
    let parent_tok = t.path().join("a").join("..").join("tokenizer");
    assert_eq!(
        inkling_preparation_preview(&valid, Some(&parent_tok)),
        Err(PreviewError::InvalidPath)
    );
}

#[test]
fn embedded_tokenizer_fields_do_not_replace_the_five_files() {
    let t = tempfile::tempdir().unwrap();
    let manifest = json!({
        "arch": "inkling2_loop",
        "tokenizer_json": "{\"pre\":\"o200k\"}",
        "chat_template": "{{ messages }}",
    });
    let pack = write_pack(t.path(), MANIFEST_NAME, &manifest, false);
    let preview = inkling_preview(&pack, None);
    assert!(preview.embedded_tokenizer && preview.embedded_chat_template);
    assert_eq!(
        preview.tokenizer,
        TokenizerPreview::Missing {
            dir: t.path().join(INKLING_TOKENIZER_DIR),
            missing: O200K_FILES.to_vec(),
        }
    );
    assert!(!preview.tokenizer_ready, "embedded manifest data is not a ready o200k preview");
    assert_eq!(preview.warnings.len(), 1);
    assert!(preview.steps.iter().any(|step| step.contains("missing") && step.contains("chat_template.jinja")));
}
