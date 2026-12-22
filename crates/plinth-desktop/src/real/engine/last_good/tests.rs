use super::*;
use plinth_engines::{
    modelmeta::{LaunchProfile, ModelStore},
    supervisor::InstanceStatus,
    Endpoint, LaunchSpec, SpecFile,
};
use std::path::Path;

const ID: &str = "owner/model/main/Q4.gguf";
const LLAMA: EngineId = EngineId::LlamaCpp;

fn fixture(root: &Path) -> (App, EngLibrary) {
    let lib = EngLibrary::new(root.join("library"));
    let file = lib.root().join("models").join(ID);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, b"fixture").unwrap();
    (App::for_test(root), lib)
}

fn report(ctx: u32) -> RunReport {
    RunReport {
        status: InstanceStatus {
            state: InstanceState::Ready,
            id: "one".into(),
            engine: LLAMA,
            pid: Some(1),
            alias: "sensitive".into(),
            port: 1,
            run_dir: "sensitive".into(),
            started_at: String::new(),
        },
        spec: LaunchSpec {
            engine: LLAMA,
            command: "sensitive.exe".into(),
            env_clear: false,
            cwd: "sensitive".into(),
            env: [("TOKEN".into(), "sensitive".into())].into(),
            args: format!(
                "-c {ctx} -ngl 0 -np 2 -b 512 -fa off -t 6 --cache-type-k f16 --cache-type-v f16"
            )
            .split_whitespace()
            .map(String::from)
            .collect(),
            files: vec![],
            endpoint: Endpoint {
                alias: "sensitive".into(),
                port: 1,
                health_path: "/".into(),
            },
        },
        explanation_steps: vec!["sensitive".into()],
        notes: vec!["sensitive".into()],
        native_messages: false,
        options: LaunchOptions::default(),
    }
}

fn req(action: Action, token: Option<String>) -> Request {
    Request {
        library: String::new(),
        model: ID.into(),
        engine: LLAMA,
        action,
        token,
    }
}

fn stage(app: &App, lib: &EngLibrary) -> String {
    let p = request(app, lib, req(Action::Preview, None)).unwrap();
    assert_eq!(p["status"], "preview");
    let token = p["token"].as_str().unwrap().to_string();
    assert_eq!(
        request(app, lib, req(Action::Apply, Some(token.clone()))).unwrap()["status"],
        "staged"
    );
    token
}

fn start(app: &App, lib: &EngLibrary, opts: &mut LaunchOptions) -> bool {
    apply_once(app, lib, ID, LLAMA, PresetId::Balanced, None, opts).is_ok()
}

#[test]
fn only_published_ready_runs_replace_history_and_no_secrets_are_in_it() {
    let tmp = tempfile::tempdir().unwrap();
    let (app, lib) = fixture(tmp.path());
    let mut opts = LaunchOptions {
        context: Some(4096),
        ..Default::default()
    };
    let mut r = report(2048);
    opts.extra_args = vec![
        "--private".into(),
        "sensitive".into(),
        "-t".into(),
        "42".into(),
    ];
    r.spec.args.extend(opts.extra_args.clone());
    record(&app, &lib, ID, &r, &opts);
    let target = path(&app, &scope(&lib, ID, LLAMA).unwrap());
    let first = fs::read_to_string(&target).unwrap();
    for s in ["sensitive", "private", "extra_args", "command"] {
        assert!(!first.contains(s));
    }
    let p = request(&app, &lib, req(Action::Preview, None)).unwrap();
    assert_eq!(p["saved"]["context"], 2048);
    assert!(p["saved"]["threads"].is_null());
    for state in [
        InstanceState::Starting,
        InstanceState::Stopping,
        InstanceState::Crashed {
            exit_code: Some(1),
            log_tail: "sensitive".into(),
        },
    ] {
        let mut failed = report(8192);
        failed.status.state = state;
        record(&app, &lib, ID, &failed, &opts);
        assert_eq!(fs::read_to_string(&target).unwrap(), first);
    }
    record(&app, &lib, ID, &report(1024), &LaunchOptions::default());
    assert_eq!(
        request(&app, &lib, req(Action::Preview, None)).unwrap()["saved"]["context"],
        1024
    );
}

#[test]
fn scope_includes_library_repository_revision_quant_and_engine() {
    let tmp = tempfile::tempdir().unwrap();
    let (app, lib) = fixture(tmp.path());
    record(&app, &lib, ID, &report(2048), &LaunchOptions::default());
    let other = EngLibrary::new(tmp.path());
    stage(&app, &lib);
    for (library, id, engine) in [
        (&other, ID, LLAMA),
        (&lib, "owner/other/main/Q4.gguf", LLAMA),
        (&lib, "other/model/main/Q4.gguf", LLAMA),
        (&lib, "owner/model/v2/Q4.gguf", LLAMA),
        (&lib, "owner/model/main/Q8.gguf", LLAMA),
        (&lib, ID, EngineId::Strata),
    ] {
        let p = request(
            &app,
            library,
            Request {
                model: id.into(),
                engine,
                ..req(Action::Preview, None)
            },
        )
        .unwrap();
        assert_eq!(p["status"], "empty");
        let mut opts = LaunchOptions::default();
        apply_once(
            &app,
            library,
            id,
            engine,
            PresetId::Balanced,
            None,
            &mut opts,
        )
        .unwrap();
        assert_eq!(opts, LaunchOptions::default());
    }
    assert_eq!(app.pending_restore.lock().unwrap().len(), 1);
}

#[test]
fn explicit_confirmation_undo_and_a_single_use_leave_settings_and_side_inputs_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let (app, lib) = fixture(tmp.path());
    let mut opts = LaunchOptions {
        alias: Some("keep".into()),
        ..Default::default()
    };
    record(&app, &lib, ID, &report(2048), &opts);
    assert_eq!(
        request(&app, &lib, req(Action::Apply, None)).unwrap_err(),
        "changed"
    );
    let token = stage(&app, &lib);
    request(&app, &lib, req(Action::Undo, Some(token))).unwrap();
    assert!(start(&app, &lib, &mut opts));
    assert_eq!(opts.context, None);
    stage(&app, &lib);
    assert!(start(&app, &lib, &mut opts));
    assert_eq!(opts.context, Some(2048));
    assert_eq!(opts.gpu_layers, Some(0));
    assert_eq!(opts.tuning.flash_attn, Some(false));
    assert_eq!(opts.tuning.threads, Some(6));
    assert_eq!(opts.alias.as_deref(), Some("keep"));
    let mut next = LaunchOptions::default();
    assert!(start(&app, &lib, &mut next));
    assert_eq!(next, LaunchOptions::default());
    assert!(!app.ui_path.exists());
}

#[test]
fn disk_edits_before_confirmation_and_start_require_a_fresh_preview() {
    let tmp = tempfile::tempdir().unwrap();
    let (app, lib) = fixture(tmp.path());
    record(&app, &lib, ID, &report(2048), &LaunchOptions::default());
    let token = request(&app, &lib, req(Action::Preview, None)).unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();
    let edited = json!({"presets":{"owner/model":{"Q4.gguf":{"ctx":8192}}}});
    fs::write(&app.ui_path, edited.to_string()).unwrap();
    assert_eq!(
        request(&app, &lib, req(Action::Apply, Some(token))).unwrap()["status"],
        "changed"
    );
    *app.ui.lock().unwrap() = edited;
    stage(&app, &lib);
    fs::write(&app.ui_path, "{").unwrap();
    let mut opts = LaunchOptions {
        context: Some(8192),
        ..Default::default()
    };
    assert!(!start(&app, &lib, &mut opts));
    assert_eq!(opts.context, Some(8192));
    assert!(app.pending_restore.lock().unwrap().is_empty());
    assert_eq!(fs::read_to_string(&app.ui_path).unwrap(), "{");
}

#[test]
fn external_profile_changes_and_new_ready_runs_invalidate_confirmation() {
    let tmp = tempfile::tempdir().unwrap();
    let (app, lib) = fixture(tmp.path());
    let store = ModelStore::new(&lib);
    let mut p = LaunchProfile::new("chat");
    p.context = Some(512);
    store.save_profile(ID, p.clone()).unwrap();
    store.set_default_profile(ID, Some("chat")).unwrap();
    record(&app, &lib, ID, &report(2048), &LaunchOptions::default());
    stage(&app, &lib);
    let mut opts = LaunchOptions {
        context: p.context,
        ..Default::default()
    };
    p.context = Some(1024);
    store.save_profile(ID, p).unwrap();
    assert!(apply_once(
        &app,
        &lib,
        ID,
        LLAMA,
        PresetId::Balanced,
        Some("chat"),
        &mut opts
    )
    .is_err());
    assert_eq!(opts.context, Some(512));
    stage(&app, &lib);
    opts.context = Some(1024);
    record(&app, &lib, ID, &report(4096), &opts);
    assert!(apply_once(
        &app,
        &lib,
        ID,
        LLAMA,
        PresetId::Balanced,
        Some("chat"),
        &mut opts
    )
    .is_err());
    assert_eq!(opts.context, Some(1024));
}

#[test]
fn corrupt_or_misplaced_data_never_applies_and_next_ready_run_repairs_it() {
    let tmp = tempfile::tempdir().unwrap();
    let (app, lib) = fixture(tmp.path());
    let key = scope(&lib, ID, LLAMA).unwrap();
    let target = path(&app, &key);
    record(&app, &lib, ID, &report(2048), &LaunchOptions::default());
    let valid = fs::read_to_string(&target).unwrap();
    for bad in [
        "{".into(),
        valid.replace("2048", "8192"),
        " ".repeat(4097),
        valid.replace("\"schema\"", "\"raw\":true,\"schema\""),
    ] {
        fs::write(&target, bad).unwrap();
        assert_eq!(
            request(&app, &lib, req(Action::Preview, None)).unwrap()["status"],
            "damaged"
        );
    }
    record(&app, &lib, ID, &report(4096), &LaunchOptions::default());
    assert_eq!(
        snapshot::read(&target, &key, LLAMA).unwrap().values.context,
        Some(4096)
    );
    assert!(snapshot::read(&target, "different", LLAMA).is_err());
}

#[test]
fn invalid_values_and_ambiguous_flags_cannot_replace_the_last_valid_record() {
    let tmp = tempfile::tempdir().unwrap();
    let (app, lib) = fixture(tmp.path());
    let opts = LaunchOptions::default();
    record(&app, &lib, ID, &report(2048), &opts);
    record(&app, &lib, ID, &report(0), &opts);
    let mut bad = report(4096);
    bad.spec.args.extend(["-c".into(), "1024".into()]);
    record(&app, &lib, ID, &bad, &opts);
    let p = request(&app, &lib, req(Action::Preview, None)).unwrap();
    assert_eq!(p["saved"]["context"], 2048);
    stage(&app, &lib);
    let mut actual = LaunchOptions {
        context: Some(4096),
        ..Default::default()
    };
    assert!(!start(&app, &lib, &mut actual));
    assert_eq!(actual.context, Some(4096));
}

#[test]
fn extra_arguments_block_apply_and_never_appear_in_the_ui_response() {
    let tmp = tempfile::tempdir().unwrap();
    let (app, lib) = fixture(tmp.path());
    record(&app, &lib, ID, &report(2048), &LaunchOptions::default());
    let base = json!({"presets":{"owner/model":{"Q4.gguf":{"extra_args":["--foo","sensitive"]}}}});
    fs::write(&app.ui_path, base.to_string()).unwrap();
    *app.ui.lock().unwrap() = base;
    let p = request(&app, &lib, req(Action::Preview, None)).unwrap();
    assert_eq!(p["status"], "extras");
    assert!(!p.to_string().contains("sensitive"));
    let token = p["token"].as_str().map(String::from);
    assert_eq!(
        request(&app, &lib, req(Action::Apply, token)).unwrap_err(),
        "changed"
    );
    assert!(app.pending_restore.lock().unwrap().is_empty());
}

#[test]
fn concurrent_writers_publish_the_latest_complete_record() {
    let tmp = tempfile::tempdir().unwrap();
    let (app, lib) = fixture(tmp.path());
    let key = scope(&lib, ID, LLAMA).unwrap();
    let target = path(&app, &key);
    std::thread::scope(|s| {
        for i in (1..=8).rev() {
            let (scope, path) = (key.clone(), target.clone());
            s.spawn(move || {
                let values = Values::effective(&report(512 * i).spec, &[]).unwrap();
                Snapshot {
                    schema: 2,
                    scope: scope.clone(),
                    engine: LLAMA,
                    ready_ms: i.into(),
                    values,
                }
                .save(&path)
                .unwrap();
                assert!(snapshot::read(&path, &scope, LLAMA).unwrap().ready_ms >= u64::from(i));
            });
        }
    });
    assert_eq!(
        snapshot::read(&target, &key, LLAMA).unwrap().values.context,
        Some(4096)
    );
}

#[test]
fn specialist_engines_take_only_adapter_fields_from_their_run_files() {
    for (engine, name, config) in [
        (
            EngineId::Basalt,
            "basalt_config.json",
            json!({"engine":{"max-context":2048}}),
        ),
        (
            EngineId::Polystrata,
            "strata-run.json",
            json!({"args":["--max-context","2048","--threads","6","--kv","int8"]}),
        ),
        (
            EngineId::Strata,
            "strata-run.json",
            json!({"args":["--max-ctx","2048","--vram-reserve","0"]}),
        ),
    ] {
        let mut spec = report(8192).spec;
        spec.engine = engine;
        spec.files = vec![SpecFile {
            name: name.into(),
            contents: config.to_string(),
        }];
        let values = Values::effective(&spec, &[]).unwrap();
        assert_eq!(values.context, Some(2048));
        let mut opts = LaunchOptions::default();
        values.overlay(&mut opts);
        assert_eq!(
            opts.tuning.threads,
            (engine == EngineId::Polystrata).then_some(6)
        );
        assert_eq!(
            opts.tuning.vram_reserve_mib,
            (engine == EngineId::Strata).then_some(0)
        );
    }
}
#[test]
fn cpu_experts_are_distinct_from_gpu_only() {
    let mut r = report(2048);
    r.spec.args[3] = "99".into();
    let gpu = Values::effective(&r.spec, &[]).unwrap();
    for args in [vec!["--cpu-moe"], vec!["--n-cpu-moe", "7"]] {
        let mut s = r.spec.clone();
        s.args.extend(args.into_iter().map(String::from));
        let saved = Values::effective(&s, &[]).unwrap();
        assert_ne!(saved, gpu);
        let mut opts = LaunchOptions {
            n_cpu_moe: Some(15),
            ..Default::default()
        };
        saved.overlay(&mut opts);
        assert_eq!(opts.gpu_layers, Some(99));
        let all = s.args.last().unwrap() == "--cpu-moe";
        assert_eq!(opts.cpu_moe_all, all);
        assert_eq!(opts.n_cpu_moe, (!all).then_some(7));
        gpu.overlay(&mut opts);
        assert!(!opts.cpu_moe_all && opts.n_cpu_moe.is_none());
    }
}

#[test]
fn legacy_placement_cannot_pin_gpu_layers_or_erase_cpu_experts() {
    let tmp = tempfile::tempdir().unwrap();
    let (app, lib) = fixture(tmp.path());
    let key = scope(&lib, ID, LLAMA).unwrap();
    let mut values =
        serde_json::to_value(Values::effective(&report(2048).spec, &[]).unwrap()).unwrap();
    values.as_object_mut().unwrap().remove("cpu_experts");
    values["gpu_layers"] = json!(99);
    Snapshot {
        schema: 1,
        scope: key.clone(),
        engine: LLAMA,
        ready_ms: 1,
        values: serde_json::from_value(values).unwrap(),
    }
    .save(&path(&app, &key))
    .unwrap();
    let mut opts = LaunchOptions {
        n_cpu_moe: Some(8),
        ..Default::default()
    };
    snapshot::read(&path(&app, &key), &key, LLAMA)
        .unwrap()
        .values
        .overlay(&mut opts);
    assert_eq!(
        (opts.context, opts.gpu_layers, opts.n_cpu_moe),
        (Some(2048), None, Some(8))
    );
}

#[test]
fn launch_file_overrides_wrong_engine_default_and_external_changes_are_preserved() {
    use plinth_engines::launchfile::{LaunchFile, LaunchFiles};
    let tmp = tempfile::tempdir().unwrap();
    let (app, lib) = fixture(tmp.path());
    let store = ModelStore::new(&lib);
    let mut other = LaunchProfile::new("other");
    other.engine = EngineId::Strata;
    store.save_profile(ID, other).unwrap();
    store.set_default_profile(ID, Some("other")).unwrap();
    record(&app, &lib, ID, &report(2048), &LaunchOptions::default());
    let key = scope(&lib, ID, LLAMA).unwrap();
    assert!(preview(&app, &lib, ID, LLAMA, &key)
        .unwrap()
        .profile
        .is_none());
    let files = LaunchFiles::new(tmp.path().join("params"));
    let mut file = LaunchFile::new(ID, LLAMA);
    file.context = Some(4096);
    files.write(ID, &file, None, false).unwrap();
    let p = preview(&app, &lib, ID, LLAMA, &key).unwrap();
    assert_eq!(p.current.context, Some(4096));
    stage(&app, &lib);
    let target = files.path_for(ID).unwrap();
    let edited = serde_json::to_string_pretty(&file).unwrap() + "  ";
    fs::write(&target, &edited).unwrap();
    let mut opts = LaunchOptions {
        context: file.context,
        ..Default::default()
    };
    assert!(apply_once(
        &app,
        &lib,
        ID,
        LLAMA,
        p.preset,
        p.profile.as_deref(),
        &mut opts
    )
    .is_err());
    assert_eq!(fs::read_to_string(target).unwrap(), edited);
}

#[test]
fn imported_native_pack_can_be_previewed_and_noop_does_not_block_start() {
    let tmp = tempfile::tempdir().unwrap();
    let (app, lib) = fixture(tmp.path());
    let id = "local/pack/imported/main.strata";
    let target = lib.root().join("models").join(id);
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::write(target, b"fixture").unwrap();
    let engine = EngineId::Strata;
    let mut run = report(2048);
    run.spec.engine = engine;
    run.status.engine = engine;
    run.spec.files = vec![SpecFile {
        name: "strata-run.json".into(),
        contents: json!({"args":["--max-ctx","2048"]}).to_string(),
    }];
    record(&app, &lib, id, &run, &LaunchOptions::default());
    let key = scope(&lib, id, engine).unwrap();
    let p = preview(&app, &lib, id, engine, &key).unwrap();
    request(
        &app,
        &lib,
        Request {
            model: id.into(),
            engine,
            ..req(Action::Apply, Some(p.token))
        },
    )
    .unwrap();
    let edited = json!({"presets":{"local/pack":{"main.strata":{"ctx":2048}}}});
    fs::write(&app.ui_path, edited.to_string()).unwrap();
    *app.ui.lock().unwrap() = edited;
    let mut opts = LaunchOptions {
        context: Some(2048),
        ..Default::default()
    };
    apply_once(&app, &lib, id, engine, PresetId::Balanced, None, &mut opts).unwrap();
    assert!(app.pending_restore.lock().unwrap().is_empty());
}

#[test]
fn a_different_profile_does_not_spend_the_default_confirmation() {
    let tmp = tempfile::tempdir().unwrap();
    let (app, lib) = fixture(tmp.path());
    record(&app, &lib, ID, &report(2048), &LaunchOptions::default());
    stage(&app, &lib);
    let mut opts = LaunchOptions::default();
    apply_once(&app, &lib, ID, LLAMA, PresetId::Balanced, Some("other"), &mut opts).unwrap();
    assert_eq!(opts, LaunchOptions::default());
    assert_eq!(app.pending_restore.lock().unwrap().len(), 1);
}
