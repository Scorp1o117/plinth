//! The PEC fake accepts the control server's --port. No Python or GPU is needed.
use super::*;
use plinth_engines::{polystrata::PolyStrataAdapter, EngineId};
use std::fs;

const ID: &str = "local/poly/imported/Model.gguf";

fn install(lib: &plinth_engines::Library, version: &str) -> (InstalledBuild, PathBuf) {
    let dir = lib.build_dir(EngineId::Polystrata, &format!("{version}-cuda13"));
    let control = lib.root().join("control").join(version);
    let python = control.join("python.exe");
    fs::create_dir_all(&dir).unwrap();
    fs::create_dir_all(control.join("serve")).unwrap();
    fs::create_dir_all(control.join("tools")).unwrap();
    fs::write(control.join("serve/server.py"), b"# fixture strata-poly").unwrap();
    fs::write(control.join("tools/strata_tokenizer.py"), b"# fixture").unwrap();
    let fake = plinth_engines::contract::fake::helper_executable();
    fs::copy(&fake, &python).unwrap();
    fs::copy(fake, dir.join("strata-poly.exe")).unwrap();
    fs::write(
        dir.join("engine.json"),
        json!({
            "engine":"polystrata", "version":version, "backend":"cuda13", "mode":"downloaded",
            "server_exe":"strata-poly.exe", "bin_dir":"", "created_at":"2026-01-01T00:00:00.000Z",
            "components":{"python":python,"control_dir":control}
        })
        .to_string(),
    )
    .unwrap();
    let build = plinth_engines::engine_build::installed_from(&dir).unwrap();
    let model = ModelFiles::from_gguf(&lib.root().join("models").join(ID)).unwrap();
    plinth_engines::qwen4::resolve_content(lib, &model, &NoProgress).unwrap();
    let adapter = PolyStrataAdapter::new(lib.clone());
    let inputs = adapter.tokenizer_inputs_for(&build, Some(&model)).unwrap();
    let (out, _) = adapter.tokenizer_status_for(&build, &model).unwrap();
    let rel = PathBuf::from("tokenizer/tokenizer.json");
    fs::create_dir_all(out.join("tokenizer")).unwrap();
    fs::write(out.join(&rel), b"{}").unwrap();
    plinth_core::fingerprint::write_stamp(&out, &inputs, &[rel.clone()]).unwrap();
    (build, out.join(rel))
}

async fn exercise(routing: bool) {
    plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
    let t = tempfile::tempdir().unwrap();
    let (app, lib, layer, host, _, _) = if routing {
        desktop_routing_rig(&t).await
    } else {
        desktop_start_rig(&t).await
    };
    assert_eq!(layer.routing, routing);
    *app.ui.lock().unwrap() = json!({"notifications":false});
    *app.hw.lock().unwrap() = Some(Arc::new(plinth_runtime::HardwareProfile {
        cpu: None,
        memory: None,
        gpus: vec![],
        cuda_driver_version: None,
        volumes: vec![],
        os: None,
        summary: Default::default(),
        notes: vec![],
        probe_ms: 0,
    }));
    let handle = exact_llama_handle(&app);
    let path = lib.root().join("models").join(ID);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, arch_gguf_bytes("unlisted", "Poly")).unwrap();
    let (old, tokenizer) = install(&lib, "0.1.66");
    let model = ModelFiles::from_gguf(&path).unwrap();
    let approved = plinth_engines::qwen4::input_identity(&lib, &model);
    let saved = || ["alpha", "beta"].map(|a| fs::read(layer.store.path(a).unwrap()).unwrap());
    let before = saved();
    let start = || {
        engine::start_instance_approved_checked(
            &app,
            &handle,
            "local/poly",
            "Model.gguf",
            "polystrata",
            json!({"preset":"low_vram","extra_args":["--threads","3"]}),
            None,
            Some(approved.clone()),
            None,
            Some(ID),
            None,
        )
    };
    start().await.unwrap_or_else(|u| panic!("{}", u.english()));
    let page = app.instance.lock().unwrap().clone();
    let supervised = host.supervisor.status().await.is_some();
    eprintln!(
        "routing={routing} pid={} supervisor={supervised} adopted={}",
        page.pid,
        host.adopted_run().is_some()
    );
    if supervised {
        engine::stop_instance_locked_inner(&app, None)
            .await
            .unwrap();
        assert!(!rv_accept_pid_alive(page.pid));
        assert!(!routing, "PolyStrata bypassed the registry");
        assert!(host.adopted_run().is_none());
        assert_eq!(layer.registry.list().await.len(), 2);
        assert_eq!(saved(), before);
        return;
    }
    assert!(routing);
    let ad = host.adopted_run().unwrap();
    let runner = layer.registry.runner_handle(&ad.alias).await.unwrap();
    assert_eq!(runner.token(), ad.runner_token());
    let spec = layer
        .registry
        .published_spec(&ad.alias, runner.token())
        .await
        .unwrap();
    assert_eq!(
        spec.executable,
        old.components["python"].canonicalize().unwrap()
    );
    assert_eq!(
        Path::new(&spec.args[0]),
        old.components["control_dir"].join("serve/server.py")
    );
    assert_eq!(spec.env["PYTHONNOUSERSITE"], "1");
    assert!(spec.args.iter().any(|a| a == "--offline"));
    assert_eq!(runner.view().pid, Some(page.pid));
    let run = host.running().unwrap();
    assert_eq!(run.engine, EngineId::Polystrata);
    assert_eq!(run.preset, PresetId::LowVram);
    assert_eq!(run.build, old.build);
    assert_eq!(page.engine, "polystrata");
    assert_eq!(page.ctx, 1024);
    let dir = runner.view().run_dir.unwrap();
    let cfg: Value =
        serde_json::from_slice(&fs::read(dir.join("strata-run.json")).unwrap()).unwrap();
    assert_eq!(cfg["port"], run.port);
    assert_eq!(cfg["exe"], json!(old.server_exe));
    assert_eq!(cfg["tokenizer"], json!(tokenizer.parent().unwrap()));
    let args = cfg["args"].as_array().unwrap();
    assert!(args
        .windows(2)
        .any(|w| w == [json!("--threads"), json!("3")]));
    assert!(args
        .windows(2)
        .any(|w| w == [json!("--max-context"), json!("1024")]));
    let chat = || v1_chat(host.gateway.addr().port(), &ad.alias);
    assert_eq!(chat().await.0, 200);
    start().await.unwrap();
    assert_eq!(host.adopted_run(), Some(ad.clone()));
    assert_eq!(runner.view().pid, Some(page.pid));
    let (restart, snapshot) = engine::workbench::Restart::capture(&app, &host)
        .await
        .unwrap()
        .unwrap();
    let (new, _) = install(&lib, "0.1.67");
    plinth_engines::active::write(&lib, EngineId::Polystrata, "0.1.67-cuda13", None, "fixture")
        .unwrap();
    let python = &new.components["python"];
    fs::remove_file(python).unwrap();
    fs::create_dir(python).unwrap();
    assert!(start().await.is_err());
    assert_eq!(host.adopted_run(), Some(ad.clone()));
    assert_eq!(chat().await.0, 200);
    engine::stop_instance_locked_inner(&app, None)
        .await
        .unwrap();
    assert!(!rv_accept_pid_alive(page.pid));
    // A regular file passes the structural checks but fails when the runner
    // attempts to create the child. Recovery still owns the original request.
    fs::remove_dir(python).unwrap();
    fs::write(python, b"fixture: no executable header").unwrap();
    let failure = restart
        .resume(&app, &handle, &host, snapshot.clone(), None)
        .await
        .unwrap_err();
    assert_eq!(
        failure.coded.code,
        Code::EngineError,
        "{}",
        failure.english()
    );
    assert!(host.running().is_none());
    assert_eq!(layer.registry.list().await.len(), 2);
    restart
        .resume(
            &app,
            &handle,
            &host,
            snapshot.clone(),
            Some(old.build.clone()),
        )
        .await
        .unwrap();
    let successor = host.adopted_run().unwrap();
    assert_ne!(ad.runner_token(), successor.runner_token());
    assert_eq!(host.running().unwrap().build, old.build);
    assert_eq!(app.instance.lock().unwrap().ctx, 1024);
    let stale = restart
        .resume(&app, &handle, &host, snapshot, None)
        .await
        .unwrap_err();
    assert_eq!(stale.coded.code, Code::SwitchBusy);
    assert_eq!(host.adopted_run(), Some(successor.clone()));
    assert_eq!(chat().await.0, 200);
    let pid = app.instance.lock().unwrap().pid;
    engine::stop_instance_locked_inner(&app, None)
        .await
        .unwrap();
    assert!(!rv_accept_pid_alive(pid));

    // The tokenizer stamp only records size. Same-size edits during registration
    // must still fail before a process can publish.
    plinth_engines::active::write(&lib, EngineId::Polystrata, "0.1.66-cuda13", None, "fixture")
        .unwrap();
    let gate = app.test_gate("workbench.registered");
    let edit = async {
        tokio::time::timeout(std::time::Duration::from_secs(20), gate.reached())
            .await
            .unwrap();
        fs::write(&tokenizer, b"[]").unwrap();
        gate.open();
    };
    let (refused, _) = tokio::join!(start(), edit);
    assert_eq!(refused.unwrap_err().coded.code, Code::InstanceInvalid);
    assert!(host.running().is_none());
    assert!(plinth_engines::mtp::maintenance_lock(&tokenizer).is_ok());
    fs::remove_file(&tokenizer).unwrap();
    assert!(start().await.is_err());
    assert!(!tokenizer.exists());
    assert_eq!(saved(), before);
    assert_eq!(layer.registry.list().await.len(), 2);
    assert!(plinth_engines::mtp::maintenance_lock(&path).is_ok());
    assert!(!lib.root().join("launch-identities").exists());
    eprintln!("chat 200, reuse, rejected Python, previous build restored, stale restart refused, PID {pid} stopped, presets unchanged");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn poly_workbench_routes_and_recovers() {
    exercise(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn poly_workbench_off_preserves_supervisor() {
    exercise(false).await;
}
