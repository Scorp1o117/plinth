//! Synthetic definitions only. No launch, migration, download or device probe.
use plinth_engines::instances::identity::{Definition, FileStamp, LaunchIdentity};
use plinth_engines::instances::{Instance, InstanceStore};
use plinth_engines::{InputIdentity, Library};
use serde_json::{json, Value};

fn legacy() -> Value {
    json!({
        "alias":"local", "created_at":"2026-01-01T00:00:00Z", "updated_at":"2026-01-01T00:00:00Z",
        "engine":{"id":"llama_cpp","follow_active":true},
        "model":{"library_id":"user/repo/main/sub/a.gguf","name":"a.gguf","size_bytes":4,"shards":1},
        "launch":{"preset":"balanced","profile":"named","flash_attn":false,"gpu_layers":0}
    })
}

#[test]
fn old_store_keeps_unhashed_and_unreadable_neighbours_untouched() {
    let temp = tempfile::tempdir().unwrap();
    let store = InstanceStore::new(&Library::new(temp.path().to_owned()));
    std::fs::create_dir_all(store.dir()).unwrap();
    let path = store.path("local").unwrap();
    let bad = store.path("future").unwrap();
    let original = legacy().to_string();
    std::fs::write(&path, &original).unwrap();
    std::fs::write(&bad, r#"{"schema":999}"#).unwrap();
    let inst = store.get("local").unwrap();
    assert!(inst.model.sha256.is_none());
    assert!(inst.engine.follow_active);
    assert_eq!(inst.launch.profile.as_deref(), Some("named"));
    assert_eq!(inst.launch.flash_attn, Some(false));
    assert_eq!(inst.launch.gpu_layers, Some(0));
    assert!(store.get("future").is_err());
    assert_eq!(std::fs::read_to_string(path).unwrap(), original);
    assert_eq!(std::fs::read_to_string(bad).unwrap(), r#"{"schema":999}"#);
}

fn file(path: &str) -> Value {
    json!({"path":path,"size_bytes":4,"sha256":"a".repeat(64)})
}

fn recorded() -> Value {
    json!({"schema":2,"instance":legacy(),"approved_inputs":"d".repeat(64),"identity":{
        "build":{"id":"llama_cpp","version":"b1","backend":"cpu","build_dir":"engines/llama_cpp/b1-cpu"},
        "effective":{"profile":"named","preset":"balanced","gpu_layers":0,
                     "tuning":{"flash_attn":false,"vision_max_tokens":0,"mmap_experts":false}},
        "vision":{"auto":null},
        "ple":{"auto":null},
        "shards":[file("user/repo/main/sub/a.gguf")],
        "companions":[],"draft":[],"tokenizer":[file("tok.json")],
        "artifacts":{"derived":{"fingerprint":"c".repeat(64),"files":{"pack":file("a.pack")}}}
    }})
}

fn parse(data: &Value) -> Definition {
    Definition::decode(&serde_json::to_vec(data).unwrap()).unwrap()
}

fn approval() -> InputIdentity {
    InputIdentity {
        id: "d".repeat(64),
        hashed: true,
    }
}

#[test]
fn old_definition_stays_unapproved_even_after_round_trip() {
    let old = parse(&legacy());
    let saved = old.encode().unwrap();
    let decoded: Instance = serde_json::from_slice(&saved).unwrap();
    assert_eq!(&decoded, old.instance());
    assert_eq!(decoded.schema, 1);
    assert!(old.identity().is_none());
    let now = parse(&recorded());
    assert!(old
        .recheck(now.instance(), now.identity().unwrap(), &approval())
        .is_err());
}

#[test]
fn new_definition_round_trips_without_losing_approved_choices() {
    let data = recorded();
    let current = parse(&data);
    let id = current.identity().unwrap();
    let captured = Definition::record(
        current.instance().clone(),
        id.clone(),
        &approval(),
        &approval(),
    )
    .unwrap();
    let saved = captured.encode().unwrap();
    assert!(serde_json::from_slice::<Instance>(&saved).is_err());
    let decoded = Definition::decode(&saved).unwrap();
    assert_eq!(decoded, captured);
    decoded
        .recheck(current.instance(), id, &approval())
        .unwrap();
    assert!(decoded.instance().model.sha256.is_none());
    assert_eq!(decoded.instance().launch.context, None);
    assert_eq!(decoded.instance().launch.profile.as_deref(), Some("named"));
    assert_eq!(
        decoded
            .identity()
            .unwrap()
            .effective
            .tuning
            .vision_max_tokens,
        Some(0)
    );
}

#[test]
fn auto_absent_auto_present_off_and_chosen_are_distinct_even_for_the_same_file() {
    let projector = file("vision/mmproj.gguf");
    let variants = [
        json!({"auto":null}),
        json!({"auto":projector}),
        json!("off"),
        json!({"file":projector}),
    ];
    for (n, vision) in variants.iter().enumerate() {
        let mut data = recorded();
        data["identity"]["vision"] = vision.clone();
        let saved = parse(&data);
        let decoded = Definition::decode(&saved.encode().unwrap()).unwrap();
        assert_eq!(decoded, saved);
        for (m, other) in variants.iter().enumerate() {
            data["identity"]["vision"] = other.clone();
            let current = parse(&data);
            assert_eq!(
                decoded
                    .recheck(current.instance(), current.identity().unwrap(), &approval())
                    .is_ok(),
                n == m
            );
        }
    }
}

#[test]
fn a_preview_or_stale_approval_cannot_authorize_capture_or_reuse() {
    let saved = parse(&recorded());
    let i = saved.instance();
    let id = saved.identity().unwrap();
    for bad in [
        InputIdentity {
            hashed: false,
            ..approval()
        },
        InputIdentity {
            id: "b".repeat(64),
            ..approval()
        },
    ] {
        assert!(Definition::record(i.clone(), id.clone(), &bad, &approval()).is_err());
        assert!(Definition::record(i.clone(), id.clone(), &approval(), &bad).is_err());
        assert!(saved.recheck(i, id, &bad).is_err());
    }
}

#[test]
fn compares_actual_bytes_even_at_the_same_path_and_length() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("part");
    std::fs::write(&path, b"aaaa").unwrap();
    let before = FileStamp::capture("ple.gguf", &path).unwrap();
    std::fs::write(&path, b"bbbb").unwrap();
    let after = FileStamp::capture("ple.gguf", &path).unwrap();
    assert_eq!(before.size_bytes, after.size_bytes);
    assert_ne!(before.sha256, after.sha256);
    let mut data = recorded();
    data["identity"]["ple"] = json!({"file":before});
    let saved = parse(&data);
    for new in [
        json!({"file":after}),
        json!({"auto":before}),
        json!({"auto":null}),
    ] {
        data["identity"]["ple"] = new;
        let now = parse(&data);
        assert!(saved
            .recheck(now.instance(), now.identity().unwrap(), &approval())
            .is_err());
    }
}

#[test]
fn later_shards_roles_profile_build_and_artifacts_all_participate() {
    let mut data = recorded();
    data["instance"]["model"]["shards"] = json!(2);
    data["instance"]["model"]["size_bytes"] = json!(8);
    let id = &mut data["identity"];
    id["shards"]
        .as_array_mut()
        .unwrap()
        .push(file("user/repo/main/sub/b.gguf"));
    id["companions"] = json!([file("side.bin")]);
    id["draft"] = json!([file("draft1.gguf"), file("draft2.gguf")]);
    let saved = parse(&data);
    for (pointer, value) in [
        ("/shards/1/sha256", json!("b".repeat(64))),
        ("/shards/1/path", json!("user/repo/main/sub/c.gguf")),
        ("/companions/0/sha256", json!("b".repeat(64))),
        ("/draft/1/sha256", json!("b".repeat(64))),
        ("/tokenizer/0/path", json!("other/tok.json")),
        ("/effective/tuning/flash_attn", json!(true)),
        ("/effective/tuning/vision_max_tokens", json!(512)),
        ("/build/version", json!("b2")),
        ("/artifacts/derived/fingerprint", json!("e".repeat(64))),
        (
            "/artifacts/derived/files/pack/sha256",
            json!("b".repeat(64)),
        ),
        ("/artifacts", json!("direct")),
    ] {
        let mut fresh = data["identity"].clone();
        *fresh.pointer_mut(pointer).unwrap() = value;
        let current: LaunchIdentity = serde_json::from_value(fresh).unwrap();
        assert!(
            saved
                .recheck(saved.instance(), &current, &approval())
                .is_err(),
            "{pointer}"
        );
    }
    let mut instance = saved.instance().clone();
    instance.port = Some(22222);
    instance.updated_at = "later".into();
    saved
        .recheck(&instance, saved.identity().unwrap(), &approval())
        .unwrap();
    instance.launch.profile = Some("another".into());
    assert!(saved
        .recheck(&instance, saved.identity().unwrap(), &approval())
        .is_err());
}

#[test]
fn invalid_or_incomplete_records_do_not_fall_back_to_legacy() {
    for (pointer, value) in [
        ("/schema", json!(3)),
        ("/approved_inputs", json!("preview")),
        (
            "/identity/build",
            json!({"id":"llama_cpp","follow_active":true}),
        ),
        ("/identity/shards", json!([])),
        ("/identity/shards/0/sha256", json!("bad")),
        ("/identity/shards/0/size_bytes", json!(5)),
        (
            "/identity/shards/0/path",
            json!("user/repo/main/sub/a.ninfer"),
        ),
        (
            "/identity/shards/0/path",
            json!("user/repo/other/sub/a.gguf"),
        ),
        ("/identity/tokenizer/0/path", json!("../escaped")),
        ("/identity/vision", json!({"off":file("x.gguf")})),
        ("/identity/vision", json!({"file":file("C:/x.gguf")})),
        ("/identity/ple", json!({"file":file("a\\b")})),
        ("/identity/effective/tuning", json!({"future_flag":true})),
        ("/identity/artifacts/derived/files", json!({})),
    ] {
        let mut bad = recorded();
        *bad.pointer_mut(pointer).unwrap() = value;
        assert!(
            Definition::decode(&serde_json::to_vec(&bad).unwrap()).is_err(),
            "{pointer}"
        );
    }
}

#[test]
fn pin_profile_and_explicit_parameters_cannot_be_replaced_by_defaults() {
    let mut data = recorded();
    data["instance"]["engine"] = data["identity"]["build"].clone();
    data["instance"]["launch"]["tuning"] = json!({"flash_attn":true,"threads":3});
    data["identity"]["effective"]["tuning"]["threads"] = json!(3);
    data["instance"]["launch"]["devices"] = json!([0, 2]);
    data["identity"]["effective"]["tuning"]["devices"] = json!([0, 2]);
    let saved = parse(&data);
    assert_eq!(saved.instance().launch.devices, "0,2");
    assert_eq!(
        saved.identity().unwrap().effective.tuning.flash_attn,
        Some(false)
    );
    for (pointer, value) in [
        ("/identity/build/version", json!("b2")),
        ("/identity/effective/profile", json!("default")),
        ("/identity/effective/preset", json!("low_vram")),
        ("/identity/effective/gpu_layers", json!(7)),
        ("/identity/effective/tuning/devices", json!([0])),
        ("/identity/effective/tuning/threads", json!(4)),
        ("/identity/effective/tuning/flash_attn", json!(true)),
    ] {
        let mut bad = data.clone();
        *bad.pointer_mut(pointer).unwrap() = value;
        assert!(
            Definition::decode(&serde_json::to_vec(&bad).unwrap()).is_err(),
            "{pointer}"
        );
    }
}

#[test]
fn inherited_and_explicit_choices_are_distinct_and_no_artifact_is_invented() {
    let mut data = recorded();
    data["instance"]["launch"]
        .as_object_mut()
        .unwrap()
        .remove("profile");
    data["identity"]["artifacts"] = json!("direct");
    data["identity"]["ple"] = json!({"file":file("listed/ple.gguf")});
    let inherited = parse(&data);
    assert!(inherited.instance().launch.profile.is_none());
    assert_eq!(
        inherited.identity().unwrap().effective.profile.as_deref(),
        Some("named")
    );
    for key in ["vision_override", "ple_override"] {
        let mut explicit = data.clone();
        explicit["identity"][key] = json!(true);
        let current = parse(&explicit);
        let decoded = Definition::decode(&current.encode().unwrap()).unwrap();
        assert_eq!(current, decoded);
        assert!(inherited
            .recheck(current.instance(), current.identity().unwrap(), &approval())
            .is_err());
    }
}

#[test]
fn a_new_envelope_in_the_legacy_store_is_preserved_and_never_downgraded() {
    let temp = tempfile::tempdir().unwrap();
    let store = InstanceStore::new(&Library::new(temp.path().to_owned()));
    std::fs::create_dir_all(store.dir()).unwrap();
    let path = store.path("local").unwrap();
    let original = parse(&recorded()).encode().unwrap();
    std::fs::write(&path, &original).unwrap();
    assert!(store.get("local").is_err());
    assert!(store.put(parse(&legacy()).instance()).is_err());
    assert_eq!(std::fs::read(path).unwrap(), original);
}

#[test]
fn adapter_content_identity_and_resolved_options_survive_the_codec() {
    use plinth_engines::adapter::NoProgress;
    use plinth_engines::instances::identity::{Artifacts, EffectiveLaunch};
    use plinth_engines::{model_digest, qwen4, LaunchOptions, ModelFiles, PresetId};

    let temp = tempfile::tempdir().unwrap();
    let library = Library::new(temp.path().to_owned());
    let mut instance = parse(&legacy()).instance().clone();
    let path = temp.path().join("models").join(&instance.model.library_id);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, b"abcd").unwrap();
    let model = ModelFiles {
        name: "a".into(),
        shards: vec![path.clone()],
        total_bytes: 4,
        facts: Default::default(),
        companions: vec![],
    };
    let preview = qwen4::input_identity(&library, &model);
    assert!(!preview.approvable());
    instance.model.sha256 =
        Some(model_digest::ensure(&library, "weights", &path, &NoProgress).unwrap());
    let approved = qwen4::input_identity(&library, &model);
    assert!(approved.approvable());

    let mut identity = parse(&recorded()).identity().unwrap().clone();
    identity.shards = vec![FileStamp::capture(&instance.model.library_id, &path).unwrap()];
    identity.tokenizer.clear();
    identity.artifacts = Artifacts::Direct;
    let mut options = LaunchOptions {
        gpu_layers: Some(0),
        cpu_moe_all: true,
        ..Default::default()
    };
    options.tuning.flash_attn = Some(false);
    identity.effective = EffectiveLaunch::from_options(
        instance.launch.profile.clone(),
        PresetId::Balanced,
        &options,
    );
    let saved = Definition::record(
        instance.clone(),
        identity.clone(),
        &approved,
        &qwen4::input_identity(&library, &model),
    )
    .unwrap();
    let decoded = Definition::decode(&saved.encode().unwrap()).unwrap();
    decoded.recheck(&instance, &identity, &approved).unwrap();
    options.cpu_moe_all = false;
    identity.effective = EffectiveLaunch::from_options(
        instance.launch.profile.clone(),
        PresetId::Balanced,
        &options,
    );
    assert!(decoded.recheck(&instance, &identity, &approved).is_err());
}

#[test]
fn explicit_alias_missing_from_effective_is_rejected() {
    let mut data = recorded();
    data["instance"]["model_alias"] = json!("wanted-route");
    let ok = |d: &Value| Definition::decode(&serde_json::to_vec(d).unwrap()).is_ok();
    let missing = ok(&data);
    data["identity"]["effective"]["alias"] = json!("different");
    let wrong = ok(&data);
    data["identity"]["effective"]["alias"] = json!("wanted-route");
    let correct = ok(&data);
    eprintln!("model_alias=wanted-route missing_accepted={missing} wrong_accepted={wrong} correct_accepted={correct}");
    assert!(correct && !missing && !wrong);
}
