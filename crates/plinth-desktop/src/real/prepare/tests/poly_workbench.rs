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

// ---- #0001: running PolyStrata update keeps the resident until the new build is ready ----

fn update_poly_build(lib: &plinth_engines::Library, version: &str) -> (InstalledBuild, PathBuf, PathBuf, PathBuf) {
    let dir = lib.build_dir(EngineId::Polystrata, &format!("{version}-cuda13"));
    let control = lib.root().join("control").join(version);
    let python = lib.root().join("control").join("python").join(if cfg!(windows) { "python.exe" } else { "python" });
    fs::create_dir_all(&dir).unwrap();
    fs::create_dir_all(control.join("serve")).unwrap();
    fs::create_dir_all(control.join("tools")).unwrap();
    fs::create_dir_all(python.parent().unwrap()).unwrap();
    let fake = plinth_engines::contract::fake::helper_executable();
    fs::copy(&fake, &python).unwrap();
    let exe_name = if cfg!(windows) { "strata-poly.exe" } else { "strata-poly" };
    let vision_name = if cfg!(windows) { "strata-vision.exe" } else { "strata-vision" };
    fs::copy(&fake, dir.join(exe_name)).unwrap();
    fs::copy(&fake, dir.join(vision_name)).unwrap();
    fs::write(dir.join("version.txt"), version).unwrap();
    for dll in ["cudart64_13.dll", "cublas64_13.dll", "cublasLt64_13.dll", "libcudart.so.13", "libcublas.so.13", "libcublasLt.so.13"] {
        fs::write(dir.join(dll), b"fixture cuda runtime").unwrap();
    }
    fs::write(control.join("serve/server.py"), b"# fixture strata-poly control\n").unwrap();
    fs::write(control.join("tools/strata_tokenizer.py"), b"# fixture tokenizer tool\n").unwrap();
    fs::write(
        dir.join("engine.json"),
        json!({
            "engine": "polystrata", "version": version, "backend": "cuda13", "mode": "downloaded",
            "server_exe": exe_name, "bin_dir": "", "created_at": "2026-01-01T00:00:00.000Z",
            "components": {"python": python, "control_dir": control}
        })
        .to_string(),
    )
    .unwrap();
    let build = plinth_engines::engine_build::installed_from(&dir).unwrap();
    (build, exe_name.into(), control, python)
}

fn prepare_tokenizer_with_adapter(lib: &plinth_engines::Library, build: &InstalledBuild, model_path: &Path) -> Result<PathBuf, String> {
    let adapter = PolyStrataAdapter::new(lib.clone());
    let model = ModelFiles::from_gguf(model_path).map_err(|e| e.to_string())?;
    let opts = LaunchOptions { build: Some(build.build.clone()), ..Default::default() };
    let plan = adapter.plan_for_hardware(&model, &opts, &HardwareFacts::default()).map_err(|e| e.to_string())?;
    let mut plan = adapter.resolve_inputs(plan, &NoProgress).map_err(|e| e.to_string())?;
    let derived = plan.derived.as_ref().ok_or_else(|| "no tokenizer plan".to_string())?;
    plan.write_cap = Some(derived.needs_bytes.saturating_add(derived.written_bytes).saturating_add(plinth_engines::convert::CAP_SLACK));
    let prepared = adapter.prepare(&plan, &NoProgress).map_err(|e| e.to_string())?;
    prepared.artifacts.get("tokenizer").cloned().ok_or_else(|| "missing tokenizer artifact".to_string())
}

fn poly_release_archive(version: &str, src: &str, fake: &Path) -> (String, Vec<u8>) {
    let build_json = json!({"version": version, "cuda": "13.0", "src": src}).to_string();
    let version_txt = version.as_bytes().to_vec();
    let exe = fs::read(fake).unwrap();
    if cfg!(windows) {
        use std::io::Write as _;
        let name = format!("strata-poly-windows-x64-{src}.zip");
        let mut out = std::io::Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut out);
            let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            for (n, b) in [("strata-poly.exe", exe.clone()), ("strata-vision.exe", exe), ("BUILD.json", build_json.into_bytes()), ("version.txt", version_txt)] {
                zip.start_file(n, options).unwrap();
                zip.write_all(&b).unwrap();
            }
            zip.finish().unwrap();
        }
        (name, out.into_inner())
    } else {
        let name = format!("strata-poly-linux-x64-cuda13-{src}.tar.gz");
        let mut ar = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast()));
        for (n, b, mode) in [
            ("strata-poly", exe.clone(), 0o755),
            ("strata-vision", exe, 0o755),
            ("BUILD.json", build_json.into_bytes(), 0o644),
            ("version.txt", version_txt, 0o644),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(b.len() as u64);
            header.set_mode(mode);
            header.set_cksum();
            ar.append_data(&mut header, n, &b[..]).unwrap();
        }
        let enc = ar.into_inner().unwrap();
        (name, enc.finish().unwrap())
    }
}

struct PolyUpdateFeed {
    base: String,
    state: Arc<std::sync::Mutex<(String, String, Vec<u8>)>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl PolyUpdateFeed {
    fn start(tag: &str, asset: String, bytes: Vec<u8>) -> Self {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop2 = stop.clone();
        let base2 = base.clone();
        let state = Arc::new(std::sync::Mutex::new((tag.to_string(), asset, bytes)));
        let state2 = state.clone();
        let join = std::thread::spawn(move || {
            while !stop2.load(std::sync::atomic::Ordering::SeqCst) {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                    continue;
                };
                let _ = stream.set_nonblocking(false);
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut first = String::new();
                let _ = reader.read_line(&mut first);
                loop {
                    let mut header = String::new();
                    if reader.read_line(&mut header).unwrap_or(0) == 0 || header == "\r\n" || header == "\n" {
                        break;
                    }
                }
                let path = first.split_whitespace().nth(1).unwrap_or("/");
                let is_head = first.starts_with("HEAD ");
                let (tag, asset, bytes) = state2.lock().unwrap().clone();
                if path.starts_with("/dl/") {
                    let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", bytes.len());
                    if !is_head {
                        let _ = stream.write_all(&bytes);
                    }
                    continue;
                }
                let digest = plinth_core::hash::sha256_bytes(&bytes);
                let body = json!({
                    "tag_name": tag, "name": tag, "html_url": format!("https://github.com/simplexai-labs/PolyStrata/releases/tag/{tag}"),
                    "published_at": "2026-12-05T00:00:00Z", "prerelease": false, "body": "fixture",
                    "assets": [{
                        "name": asset, "size": bytes.len(), "digest": format!("sha256:{digest}"),
                        "browser_download_url": format!("{base2}/dl/{asset}")
                    }]
                });
                let body = serde_json::to_vec(&body).unwrap();
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all(&body);
            }
        });
        Self { base, state, stop, join: Some(join) }
    }
}

impl Drop for PolyUpdateFeed {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

struct PolyGithubEnv(Option<std::ffi::OsString>, Option<std::ffi::OsString>);
impl Drop for PolyGithubEnv {
    fn drop(&mut self) {
        match self.0.take() {
            Some(old) => std::env::set_var("PLINTH_TEST_GITHUB", old),
            None => std::env::remove_var("PLINTH_TEST_GITHUB"),
        }
        match self.1.take() {
            Some(old) => std::env::set_var("PLINTH_NO_MIRROR", old),
            None => std::env::remove_var("PLINTH_NO_MIRROR"),
        }
    }
}

async fn desktop_turn(app: &Arc<App>, handle: &tauri::AppHandle, id: &'static str) -> String {
    use tauri::Listener;
    let result = Arc::new(std::sync::Mutex::new(None));
    let observed = result.clone();
    let listener = handle.listen("chat://delta", move |event| {
        let v: Value = serde_json::from_str(event.payload()).unwrap();
        if v["id"] == id && v["done"] == true {
            let outcome = match v.get("error") {
                Some(err) => err["code"].as_str().expect("coded refusal"),
                None => "ok",
            };
            *observed.lock().unwrap() = Some(outcome.to_owned());
        }
    });
    crate::real::chat::run_chat(app.clone(), handle.clone(), id.into(), vec![json!({"role":"user","content":"hello"})], None).await;
    handle.unlisten(listener);
    let outcome = result.lock().unwrap().take().expect("desktop chat completes");
    eprintln!("CHAT {id} state={} result={outcome}", app.instance.lock().unwrap().state);
    outcome
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn poly_update_with_missing_tokenizer_keeps_the_running_instance_then_switches_after_explicit_prepare() {
    plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
    let t = tempfile::tempdir().unwrap();
    let (app, lib, layer, host, _, _) = desktop_routing_rig(&t).await;
    assert!(layer.routing);
    *app.ui.lock().unwrap() = json!({"notifications": false});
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
    let repo = "local/poly";
    let file = "Model.gguf";
    let id = "local/poly/main/Model.gguf";
    let path = lib.root().join("models").join(id);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, arch_gguf_bytes("unlisted", "Poly")).unwrap();
    let model = ModelFiles::from_gguf(&path).unwrap();
    plinth_engines::qwen4::resolve_content(&lib, &model, &NoProgress).unwrap();
    let (old, old_exe, old_control, _old_python) = update_poly_build(&lib, "0.1.66");
    assert_eq!(old_exe, PathBuf::from(if cfg!(windows) { "strata-poly.exe" } else { "strata-poly" }));
    prepare_tokenizer_with_adapter(&lib, &old, &path).expect("the old build's tokenizer is prepared by the trusted flow");
    plinth_engines::active::write(&lib, EngineId::Polystrata, "0.1.66-cuda13", None, "fixture").unwrap();
    let approved = plinth_engines::qwen4::input_identity(&lib, &model);
    let saved = || {
        let mut names = layer.store.aliases();
        names.sort();
        names.into_iter().map(|a| fs::read(layer.store.path(&a).unwrap()).unwrap()).collect::<Vec<_>>()
    };
    let before = saved();
    let start = || {
        engine::start_instance_approved_checked(
            &app, &handle, repo, file, "polystrata",
            json!({"preset": "low_vram", "extra_args": ["--threads", "3"]}),
            None, Some(approved.clone()), None, Some(id), None,
        )
    };
    start().await.unwrap_or_else(|u| panic!("{}", u.english()));
    let old_ad = host.adopted_run().expect("routed old instance");
    let old_page = app.instance.lock().unwrap().clone();
    let old_runner = layer.registry.runner_handle(&old_ad.alias).await.unwrap();
    let old_token = old_runner.token();
    assert_eq!(old_runner.view().pid, Some(old_page.pid));
    assert_eq!(old_page.state, "running");
    assert_eq!(v1_chat(host.gateway.addr().port(), &old_ad.alias).await.0, 200);
    app.gateway_is_live(host.gateway.addr());
    let chat = |id| desktop_turn(&app, &handle, id);
    assert_eq!(chat("before").await, "ok");

    let src = "deadbeef12345678";
    let expected_to = "0.1.67+deadbeef";
    let fake = plinth_engines::contract::fake::helper_executable();
    let (asset, archive) = poly_release_archive("0.1.67", src, &fake);
    let feed = PolyUpdateFeed::start("v0.2.20-poly.13", asset, archive);
    let old_github = std::env::var_os("PLINTH_TEST_GITHUB");
    let old_mirror = std::env::var_os("PLINTH_NO_MIRROR");
    std::env::set_var("PLINTH_TEST_GITHUB", &feed.base);
    std::env::set_var("PLINTH_NO_MIRROR", "1");
    let _env = PolyGithubEnv(old_github, old_mirror);

    // 1. Update to a freshly installed build with no tokenizer: the update stages the build but
    // must not stop or replace the running instance; the active pointer returns to the old build.
    let update = async |task: &'static str| {
        let cancel = crate::real::engupd::begin(&app).unwrap();
        let result = crate::real::engupd::rv_accept_run_update(
            &app, &handle, task, EngineId::Polystrata, cancel, true,
            plinth_engines::host::IfRunning::StopIfGeneration(old_ad.generation), None,
        ).await;
        let mut status = app.eng_update.lock().unwrap();
        status.busy = false;
        status.cancel = None;
        result.unwrap()
    };
    let wait = async |gate: &crate::real::state::TestGate| {
        tokio::time::timeout(std::time::Duration::from_secs(60), gate.reached()).await.expect("update reached the test gate");
    };
    let stage = app.test_gate("engupd.staging");
    let (first, turns) = tokio::join!(update("poly-update-missing-tokenizer"), async {
        wait(&stage).await;
        assert_eq!(crate::real::engupd::begin(&app).unwrap_err().code, plinth_core::msg::Code::EngineUpdateBusy);
        let status = v1_chat(host.gateway.addr().port(), &old_ad.alias).await.0;
        eprintln!("CHAT staging gateway={status}");
        assert_eq!(status, 200);
        let live = chat("staging").await;
        app.instance.lock().unwrap().instance_id.push_str(":stale");
        let stale = chat("stale-page").await;
        app.instance.lock().unwrap().instance_id = old_page.instance_id.clone();
        let backend = host.gateway.backend().unwrap();
        host.gateway.set_backend_tagged(Some(backend.clone()), Some(old_ad.generation + 1));
        let replaced = chat("wrong-generation").await;
        let mut wrong = backend.clone();
        wrong.alias = "beta".into();
        host.gateway.set_backend_tagged(Some(wrong), Some(old_ad.generation));
        let misrouted = chat("wrong-backend").await;
        host.gateway.set_backend_tagged(Some(backend), Some(old_ad.generation));
        app.instance.lock().unwrap().alias = "beta".into();
        let other = chat("wrong-model").await;
        app.instance.lock().unwrap().alias = old_page.alias.clone();
        stage.open();
        [live, stale, replaced, misrouted, other]
    });
    assert!(app.eng_update.lock().unwrap().staging_instance.is_none());
    let new_dir_name = "0.1.67+deadbeef-cuda13";
    let new_build = plinth_engines::engine_build::installed_from(&lib.build_dir(EngineId::Polystrata, new_dir_name));
    let new_build = new_build.expect("the new build is staged in the library");
    assert_eq!(new_build.build.version, expected_to);
    assert_eq!(first["outcome"], "failed", "{first}");
    assert_eq!(first["failed_step"], "restart", "{first}");
    assert_eq!(first["active_version"], "0.1.66");
    assert_eq!(first["model"]["rolled_back"], true, "{first}");
    assert_eq!(plinth_engines::active::read(&lib, EngineId::Polystrata).unwrap().active, "0.1.66-cuda13");
    assert_eq!(host.adopted_run().as_ref(), Some(&old_ad), "the old publication is the same generation");
    assert_eq!(old_runner.token(), old_token);
    assert_eq!(old_runner.view().pid, Some(old_page.pid));
    assert!(rv_accept_pid_alive(old_page.pid));
    let page = app.instance.lock().unwrap().clone();
    assert_eq!(page.state, "running");
    assert_eq!(page.instance_id, old_page.instance_id);
    assert_eq!(page.pid, old_page.pid);
    assert_eq!(chat("kept").await, "ok");
    assert_eq!(v1_chat(host.gateway.addr().port(), &old_ad.alias).await.0, 200);
    assert_eq!(saved(), before, "persisted definitions/pins are untouched");
    let adapter = PolyStrataAdapter::new(lib.clone());
    assert!(matches!(adapter.tokenizer_status_for(&new_build, &model).unwrap().1, plinth_core::fingerprint::Status::Missing));

    // 2. Explicit preparation failure (the recorded tool is missing) keeps the old instance too.
    let tool = old_control.join("tools").join("strata_tokenizer.py");
    let tool_bytes = fs::read(&tool).unwrap();
    fs::remove_file(&tool).unwrap();
    assert!(prepare_tokenizer_with_adapter(&lib, &new_build, &path).is_err());
    fs::write(&tool, &tool_bytes).unwrap();
    assert_eq!(host.adopted_run().as_ref(), Some(&old_ad));
    assert_eq!(old_runner.view().pid, Some(old_page.pid));
    assert_eq!(v1_chat(host.gateway.addr().port(), &old_ad.alias).await.0, 200);
    assert!(matches!(adapter.tokenizer_status_for(&new_build, &model).unwrap().1, plinth_core::fingerprint::Status::Missing));

    // 3. Trusted explicit preparation for the exact new build makes the second update switch.
    let new_tokenizer = prepare_tokenizer_with_adapter(&lib, &new_build, &path).expect("explicit prepare makes the new build's tokenizer");
    assert!(new_tokenizer.join("tokenizer.json").is_file());
    assert!(adapter.tokenizer_status_for(&new_build, &model).unwrap().1.usable());
    let stage = app.test_gate("engupd.staging");
    let stopped = app.test_gate("engupd.stopped");
    let (second, (live, down, pending, probe)) = tokio::join!(update("poly-update-ready"), async {
        wait(&stage).await;
        let live = chat("before-switch").await;
        // A turn that was still inspecting the old run must not be sent to its successor.
        let probe = app.test_gate("chat.after_facts");
        let mut pending = Box::pin(chat("cross-switch"));
        tokio::select! {
            result = &mut pending => panic!("turn finished before the probe gate: {result}"),
            _ = wait(&probe) => {}
        }
        stage.open();
        wait(&stopped).await;
        assert!(host.running().is_none());
        let down = chat("stopped").await;
        stopped.open();
        (live, down, pending, probe)
    });
    probe.open();
    let stale = pending.await;
    assert!(app.eng_update.lock().unwrap().staging_instance.is_none());
    assert_eq!(second["outcome"], "switched", "{second}");
    assert_eq!(second["to"], expected_to, "{second}");
    assert_eq!(second["active_version"], expected_to, "{second}");
    assert_eq!(plinth_engines::active::read(&lib, EngineId::Polystrata).unwrap().active, new_dir_name);
    let new_ad = host.adopted_run().expect("the new build is routed");
    assert_ne!(new_ad.runner_token(), old_token);
    let new_runner = layer.registry.runner_handle(&new_ad.alias).await.unwrap();
    let new_page = app.instance.lock().unwrap().clone();
    assert_eq!(new_runner.view().pid, Some(new_page.pid));
    assert_eq!(new_page.state, "running");
    assert_eq!(new_page.alias, new_ad.alias);
    assert_eq!(host.running().unwrap().build.version, expected_to);
    assert!(!rv_accept_pid_alive(old_page.pid), "the superseded old runner was stopped");
    assert!(rv_accept_pid_alive(new_page.pid));
    assert_eq!(v1_chat(host.gateway.addr().port(), &new_ad.alias).await.0, 200);
    let resumed = chat("restarted").await;
    assert_eq!(saved(), before, "persisted definitions/pins are untouched");
    assert!(lib.build_dir(EngineId::Polystrata, "0.1.66-cuda13").is_dir());
    engine::stop_instance_locked_inner(&app, None).await.unwrap();
    assert!(!rv_accept_pid_alive(new_page.pid));
    eprintln!("KEPT_MODEL {}", first["model"]);
    eprintln!("RESTARTED_MODEL {}", second["model"]);
    assert!(first["model"]["old_build_restarted"].is_null(), "the old process never stopped: {}", first["model"]);
    assert_eq!(first["model"]["kept_running"], true);
    assert_eq!(first["model"]["restarted"], false);
    assert_eq!(first["model"]["restart_error"], false);
    assert_eq!(second["model"]["restarted"], true);
    assert_ne!(second["model"]["kept_running"], true);
    assert_eq!(turns, ["ok", "chat_no_model", "chat_no_model", "chat_no_model", "chat_no_model"]);
    assert_eq!(live, "ok");
    assert_eq!(down, "chat_no_model");
    assert_eq!(stale, "chat_no_model");
    assert_eq!(resumed, "ok");
}

// ---- #0002: one full shard read per routed launch, with launch-scoped content rechecks ----

fn micro_split_part(index: u32, fill: u8) -> Vec<u8> {
    use plinth_hub::gguf::builder::{GgufBuilder, V};
    let mut b = GgufBuilder::new()
        .kv("general.architecture", V::Str("qwen4exp".into()))
        .kv("qwen4exp.block_count", V::U32(41))
        .kv("qwen4exp.context_length", V::U32(4096))
        .tensor(&format!("blk.{index}.attn_q.weight"), &[16, 16], 0)
        .build(64);
    if let Some(last) = b.last_mut() {
        *last ^= fill;
    }
    b
}

struct SplitRig {
    _tmp: tempfile::TempDir,
    app: Arc<App>,
    lib: plinth_engines::Library,
    layer: Arc<crate::real::instances::Instances>,
    host: Arc<plinth_engines::host::EngineHost>,
    handle: tauri::AppHandle,
    id: String,
    repo: &'static str,
    file: &'static str,
    shard1: PathBuf,
    shard2: PathBuf,
    model: ModelFiles,
    approved: plinth_engines::types::InputIdentity,
    approved_shards: Vec<Value>,
}

impl SplitRig {
    async fn new() -> Self {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (app, lib, layer, host, _, _) = desktop_routing_rig(&t).await;
        *app.ui.lock().unwrap() = json!({"notifications": false});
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
        let repo = "local/split";
        let file = "model-00001-of-00002.gguf";
        let id = "local/split/main/model-00001-of-00002.gguf";
        let dir = lib.root().join("models/local/split/main");
        fs::create_dir_all(&dir).unwrap();
        let shard1 = dir.join(file);
        let shard2 = dir.join("model-00002-of-00002.gguf");
        let b1 = micro_split_part(0, 1);
        let b2 = micro_split_part(1, 2);
        fs::write(&shard1, &b1).unwrap();
        fs::write(&shard2, &b2).unwrap();
        let model = ModelFiles::from_gguf(&shard1).unwrap();
        assert_eq!(model.shards, vec![shard1.clone(), shard2.clone()]);
        plinth_engines::qwen4::resolve_content(&lib, &model, &NoProgress).unwrap();
        let (build, _, _, _) = update_poly_build(&lib, "0.1.66");
        prepare_tokenizer_with_adapter(&lib, &build, &shard1).expect("fixture tokenizer prepared");
        plinth_engines::active::write(&lib, EngineId::Polystrata, "0.1.66-cuda13", None, "fixture").unwrap();
        let approved = plinth_engines::qwen4::input_identity(&lib, &model);
        let sha1 = plinth_core::hash::sha256_file(&shard1).unwrap().0;
        let sha2 = plinth_core::hash::sha256_file(&shard2).unwrap().0;
        let approved_shards = vec![
            json!({"path": shard1, "size": b1.len(), "sha256": sha1}),
            json!({"path": shard2, "size": b2.len(), "sha256": sha2}),
        ];
        Self { _tmp: t, app, lib, layer, host, handle, id: id.into(), repo, file, shard1, shard2, model, approved, approved_shards }
    }

    async fn start(&self, approved_shards: Option<&[Value]>) -> Result<(), UiErr> {
        engine::start_instance_approved_checked(
            &self.app,
            &self.handle,
            self.repo,
            self.file,
            "polystrata",
            json!({"preset": "low_vram", "extra_args": ["--threads", "3"]}),
            None,
            Some(self.approved.clone()),
            None,
            Some(&self.id),
            approved_shards,
        )
        .await
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn desktop_chat_bound_to_runner_after_peer_proof() {
    let rig = SplitRig::new().await;
    let (app, host, registry) = (&rig.app, &rig.host, &rig.layer.registry);
    app.gateway_is_live(host.gateway.addr());
    for name in ["alpha", "beta"] {
        registry.remove(name).await.unwrap();
    }
    let bytes_seen = async || {
        let port = host.running().unwrap().port;
        let health = app.http.get(format!("http://127.0.0.1:{port}/health")).send().await.unwrap();
        health.json::<Value>().await.unwrap()["chat_bytes"].as_u64().unwrap()
    };
    rig.start(None).await.unwrap();
    let mut outcomes = Vec::new();
    for same_alias in [true, false] {
        let old = host.adopted_run().unwrap();
        app.eng_update.lock().unwrap().staging_instance = Some(engine::adopted_page_token(&old));
        let gate = app.test_gate("chat.after_proof");
        let mut pending = Box::pin(desktop_turn(app, &rig.handle, "after-proof"));
        tokio::select! {
            result = &mut pending => panic!("turn finished before POST gate: {result}"),
            reached = tokio::time::timeout(std::time::Duration::from_secs(30), gate.reached()) => reached.unwrap(),
        }
        engine::stop_instance_locked_inner(app, None).await.unwrap();
        if same_alias {
            rig.start(None).await.unwrap();
        } else {
            engine::start_instance_approved_checked(
                app, &rig.handle, rig.repo, rig.file, "polystrata",
                json!({"preset":"low_vram","extra_args":["--threads","4"]}),
                None, Some(rig.approved.clone()), None, Some(&rig.id), None,
            ).await.unwrap();
        }
        let new = host.adopted_run().unwrap();
        assert_ne!(old.runner_token(), new.runner_token());
        assert_eq!(old.alias == new.alias, same_alias);
        assert_eq!(registry.snapshot().await.entries().len(), 1);
        app.eng_update.lock().unwrap().staging_instance = None;
        let before = bytes_seen().await;
        gate.open();
        let result = pending.await;
        let delta = bytes_seen().await - before;
        eprintln!("POST_GATE same_alias={same_alias} result={result} successor_chat_bytes={delta}");
        outcomes.push((result, delta));
        assert_eq!(desktop_turn(app, &rig.handle, "current").await, "ok");
        assert!(bytes_seen().await > before + delta);
        assert_eq!(v1_chat(host.gateway.addr().port(), &old.alias).await.0, 200, "ordinary compatibility routing still works");
    }
    engine::stop_instance_locked_inner(app, None).await.unwrap();
    assert!(outcomes.iter().all(|(result, delta)| result != "ok" && *delta == 0), "{outcomes:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn poly_user_stop_wins_over_update_and_recovery() {
    let rig = SplitRig::new().await;
    let (app, lib, host, handle) = (&rig.app, &rig.lib, &rig.host, &rig.handle);
    app.gateway_is_live(host.gateway.addr());
    let (asset, archive) = poly_release_archive("0.1.67", "deadbeef12345678", &plinth_engines::contract::fake::helper_executable());
    let feed = PolyUpdateFeed::start("v0.2.20-poly.13", asset, archive);
    let _env = PolyGithubEnv(std::env::var_os("PLINTH_TEST_GITHUB"), std::env::var_os("PLINTH_NO_MIRROR"));
    std::env::set_var("PLINTH_TEST_GITHUB", &feed.base);
    std::env::set_var("PLINTH_NO_MIRROR", "1");
    let update = || {
        let (app, handle) = (app.clone(), handle.clone());
        let generation = host.adopted_run().unwrap().generation;
        tokio::spawn(async move {
            let cancel = crate::real::engupd::begin(&app).unwrap();
            let result = crate::real::engupd::rv_accept_run_update(
                &app, &handle, "poly-user-stop", EngineId::Polystrata, cancel, true,
                plinth_engines::host::IfRunning::StopIfGeneration(generation), None,
            ).await.unwrap();
            let mut status = app.eng_update.lock().unwrap();
            status.busy = false;
            status.cancel = None;
            result
        })
    };
    rig.start(None).await.unwrap();
    let staged = update().await.unwrap();
    assert_eq!(staged["model"]["kept_running"], true, "{staged}");
    // The preflight will reject the unprepared tokenizer. A queued Stop can
    // still stop the retained process before the updater synchronizes its page.
    let veto = app.sync_test_gate("engupd.before_preflight");
    let waiting = veto.clone();
    let reached = tokio::task::spawn_blocking(move || waiting.wait_reached());
    let task = update();
    tokio::time::timeout(std::time::Duration::from_secs(30), reached).await.unwrap().unwrap();
    let mut stop = Box::pin(engine::stop_instance(app, handle));
    tokio::select! {
        biased;
        early = &mut stop => panic!("Stop did not queue during preflight: {early:?}"),
        _ = std::future::ready(()) => {}
    }
    veto.open();
    stop.await.unwrap();
    let refused = task.await.unwrap();
    eprintln!("STOP_PREFLIGHT model={} running={}", refused["model"], host.running().is_some());
    assert!(host.running().is_none());
    assert_eq!(refused["model"]["rolled_back"], true);
    assert_eq!(refused["model"]["stopped_by_user"], true);
    assert_eq!(refused["model"]["kept_running"], false);
    rig.start(None).await.unwrap();
    let dir = "0.1.67+deadbeef-cuda13";
    let build = plinth_engines::engine_build::installed_from(&lib.build_dir(EngineId::Polystrata, dir)).unwrap();
    let tokenizer = prepare_tokenizer_with_adapter(lib, &build, &rig.shard1).unwrap().join("tokenizer.json");

    // Stop takes the switch gate and queues on the host operation held by the update.
    let gate = app.sync_test_gate("engupd.before_preflight");
    let waiting = gate.clone();
    let reached = tokio::task::spawn_blocking(move || waiting.wait_reached());
    let task = update();
    tokio::time::timeout(std::time::Duration::from_secs(30), reached).await.unwrap().unwrap();
    let mut stop = Box::pin(engine::stop_instance(app, handle));
    tokio::select! {
        biased;
        early = &mut stop => panic!("Stop did not wait on the update: {early:?}"),
        _ = std::future::ready(()) => {}
    }
    assert!(app.switch_gate.try_lock().is_err());
    gate.open();
    stop.await.unwrap();
    let switched = task.await.unwrap();
    let revived = host.running().is_some();
    eprintln!("STOP_SWITCH model={} running={revived}", switched["model"]);
    assert_eq!(switched["outcome"], "switched", "{switched}");
    assert_eq!(plinth_engines::active::read(lib, EngineId::Polystrata).unwrap().active, dir);
    if revived { engine::stop_instance_locked_inner(app, None).await.unwrap(); }
    rig.start(None).await.unwrap();
    assert_eq!(desktop_turn(app, handle, "explicit-after-stop").await, "ok");
    engine::stop_instance_locked_inner(app, None).await.unwrap();

    // Fail the replacement after preflight. Stop while rollback is about to
    // restart the old build, then exercise the same recovery without a Stop.
    let mut restored = Vec::new();
    for user_stop in [true, false] {
        plinth_engines::active::write(lib, EngineId::Polystrata, "0.1.66-cuda13", None, "fixture").unwrap();
        rig.start(None).await.unwrap();
        let stopped = app.test_gate("engupd.stopped");
        let recovery = app.test_gate("engupd.recovery.before_start");
        let task = update();
        tokio::time::timeout(std::time::Duration::from_secs(30), stopped.reached()).await.unwrap();
        let saved = fs::read(&tokenizer).unwrap();
        fs::remove_file(&tokenizer).unwrap();
        stopped.open();
        tokio::time::timeout(std::time::Duration::from_secs(30), recovery.reached()).await.unwrap();
        if user_stop { engine::stop_instance(app, handle).await.unwrap(); }
        recovery.open();
        let failed = task.await.unwrap();
        fs::write(&tokenizer, saved).unwrap();
        let running = host.running().is_some();
        eprintln!("STOP_RECOVERY user_stop={user_stop} model={} running={running}", failed["model"]);
        assert_eq!(plinth_engines::active::read(lib, EngineId::Polystrata).unwrap().active, "0.1.66-cuda13");
        restored.push((failed, running));
        if !running { rig.start(None).await.unwrap(); }
        assert_eq!(desktop_turn(app, handle, "after-rollback").await, "ok");
        engine::stop_instance_locked_inner(app, None).await.unwrap();
    }
    assert!(!revived && !restored[0].1 && restored[1].1);
    assert_eq!(switched["model"]["stopped_by_user"], true);
    assert_eq!(restored[0].0["model"]["stopped_by_user"], true);
    assert_eq!(restored[0].0["model"]["rolled_back"], true);
    assert!(restored[0].0["model"]["old_build_restarted"].is_null());
    assert_eq!(restored[1].0["model"]["old_build_restarted"], true);

    // Capture the same command that Tauri queues, but let a later explicit
    // start win before the executor polls it. Stop belongs to the old run only.
    rig.start(None).await.unwrap();
    let old = host.adopted_run().unwrap();
    let _cancel = crate::real::engupd::begin(app).unwrap();
    let delayed = engine::stop_instance(app, handle);
    assert_eq!(app.eng_update.lock().unwrap().stop_requested, Some(engine::adopted_page_token(&old)));
    engine::stop_instance_locked_inner(app, None).await.unwrap();
    *app.eng_update.lock().unwrap() = Default::default();
    rig.start(None).await.unwrap();
    let successor = host.adopted_run().unwrap();
    assert_ne!(successor, old);
    delayed.await.unwrap();
    assert_eq!(host.adopted_run(), Some(successor));
    assert_eq!(desktop_turn(app, handle, "successor-after-late-stop").await, "ok");
    engine::stop_instance_locked_inner(app, None).await.unwrap();
}

impl SplitRig {
    fn update(&self) -> tokio::task::JoinHandle<Value> {
        let (app, handle) = (self.app.clone(), self.handle.clone());
        let generation = self.host.adopted_run().unwrap().generation;
        tokio::spawn(async move {
            let cancel = crate::real::engupd::begin(&app).unwrap();
            let result = crate::real::engupd::rv_accept_run_update(
                &app, &handle, "poly-overlap", EngineId::Polystrata, cancel, true,
                plinth_engines::host::IfRunning::StopIfGeneration(generation), None,
            ).await.unwrap();
            *app.eng_update.lock().unwrap() = Default::default();
            result
        })
    }
}

async fn ready_update(rig: &SplitRig) -> (PolyUpdateFeed, PolyGithubEnv, InstalledBuild, PathBuf) {
    const NEW: &str = "0.1.67+deadbeef-cuda13";
    let (app, lib, host) = (&rig.app, &rig.lib, &rig.host);
    app.gateway_is_live(host.gateway.addr());
    let (asset, archive) = poly_release_archive("0.1.67", "deadbeef12345678", &plinth_engines::contract::fake::helper_executable());
    let feed = PolyUpdateFeed::start("v0.2.20-poly.13", asset, archive);
    let _env = PolyGithubEnv(std::env::var_os("PLINTH_TEST_GITHUB"), std::env::var_os("PLINTH_NO_MIRROR"));
    std::env::set_var("PLINTH_TEST_GITHUB", &feed.base);
    std::env::set_var("PLINTH_NO_MIRROR", "1");
    let engine = EngineId::Polystrata;
    let starts = lib.root().join("control/python/plinth-test-starts");
    fs::write(&starts, b"").unwrap();
    let count = || fs::read_to_string(&starts).unwrap().lines().count();
    rig.start(None).await.unwrap();
    assert_eq!(count(), 1);
    assert_eq!(rig.update().await.unwrap()["model"]["kept_running"], true);
    let build = plinth_engines::engine_build::installed_from(&lib.build_dir(engine, NEW)).unwrap();
    prepare_tokenizer_with_adapter(lib, &build, &rig.shard1).unwrap();
    (feed, _env, build, starts)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn poly_deferred_rollback_respects_another_hosts_selection() {
    use plinth_engines::{active, gateway::{Gateway, GatewayConfig}, host::{EngineHost, IfRunning}};
    const OLD: &str = "0.1.66-cuda13";
    let rig = SplitRig::new().await;
    let (_feed, _env, build, starts) = ready_update(&rig).await;
    let (host, lib, engine) = (&rig.host, &rig.lib, EngineId::Polystrata);
    let owner = host.adopted_run().unwrap();
    let other = Arc::new(EngineHost::new(plinth_engines::Library::new(lib.root()), Gateway::start(GatewayConfig {
        listen: "127.0.0.1:0".parse().unwrap(), ..Default::default()
    }).await.unwrap()));
    let path = lib.engines_dir(engine).join("active.json");
    let blocker = path.with_extension("json.tmp");
    let mut failures = vec![];
    for stop in [false, true] {
        // With no registered stop path the host refuses without disturbing the live runner.
        if stop { host.set_adopted_registry(None); }
        for case in ["different", "same", "unchanged", "io"] {
            let old = active::write(lib, engine, OLD, None, "fixture").unwrap();
            let updater = tokio::task::block_in_place(|| crate::real::engupd::make_updater(&rig.app, lib.root())).unwrap();
            let peer = other.clone();
            let new = active::dir_name(&build);
            let (tx, rx) = std::sync::mpsc::channel();
            let result = host.update_engine_with_preflight(
                &updater, engine, &Default::default(), IfRunning::StopIfGeneration(owner.generation),
                &plinth_engines::adapter::NoProgress, move |_| {
                    // Synchronous boundary after selection, before either rollback. Only the
                    // second host writes here, while the first still holds its operation lock.
                    let lib = &peer.library;
                    let selected = active::read(lib, engine).unwrap();
                    assert_eq!(selected.active, new);
                    if case == "different" {
                        active::write(lib, engine, OLD, Some(&new), "explicit selection").unwrap();
                    } else if case == "same" {
                        // Use the same note and previous build too. Wait only for the timestamp
                        // precision of active.json, never for a racing operation to finish.
                        let start = std::time::Instant::now();
                        while plinth_engines::library::utc_iso(std::time::SystemTime::now()) == selected.switched_at {
                            assert!(start.elapsed() < std::time::Duration::from_secs(2));
                            std::thread::sleep(std::time::Duration::from_millis(1));
                        }
                        let next = active::write(lib, engine, &new, selected.previous.as_deref(), &selected.note).unwrap();
                        assert_ne!(next.switched_at, selected.switched_at);
                    } else if case == "io" {
                        fs::create_dir(lib.engines_dir(engine).join("active.json.tmp")).unwrap();
                    }
                    tx.send(fs::read(lib.engines_dir(engine).join("active.json")).unwrap()).unwrap();
                    if stop { Ok(()) } else { Err("fixture preflight refusal".into()) }
                },
            ).await;
            let before = rx.try_recv().expect("preflight ran");
            if case == "io" { fs::remove_dir(&blocker).unwrap(); }
            let after = active::read(lib, engine).unwrap();
            let restored = case == "unchanged";
            let diagnostic = if case == "io" { "active.json.tmp" } else { "selection changed before recovery" };
            let pointer_ok = if restored {
                after.active == old.active && after.previous == old.previous
            } else {
                fs::read(&path).unwrap() == before
            };
            let diagnostic_ok = if stop {
                let plinth_engines::Error::Refused { code, message, params } = result.unwrap_err() else { panic!("expected stop refusal") };
                assert_eq!(code, plinth_core::msg::Code::StopFailed);
                assert!(message.contains("no exact stop path"));
                assert_eq!(params["detail"], message);
                message.contains("could not be restored") != restored && (restored || message.contains(diagnostic))
            } else {
                let r = result.unwrap();
                assert!(r.kept_running && r.restarted.is_none());
                let report = r.update.unwrap();
                assert!(report.message.contains("fixture preflight refusal"));
                assert_eq!(report.failed_step.as_deref(), Some("restart"));
                r.rolled_back == Some(restored) && r.rollback_error.is_some() != restored
                    && (restored || (report.active_version.is_none() && report.previous_build.is_none()
                        && r.rollback_error.as_deref().is_some_and(|e| e.contains(diagnostic))))
                    && report.message.contains("could not be restored") != restored
            };
            assert_eq!(host.adopted_run().as_ref(), Some(&owner));
            assert_eq!(fs::read_to_string(&starts).unwrap().lines().count(), 1);
            eprintln!("DEFERRED stop={stop} case={case} active={} pointer_ok={pointer_ok} diagnostic_ok={diagnostic_ok} starts=1", after.active);
            if !pointer_ok || !diagnostic_ok { failures.push((stop, case)); }
        }
    }
    host.set_adopted_registry(Some(rig.layer.registry.clone()));
    assert_eq!(desktop_turn(&rig.app, &rig.handle, "still serving").await, "ok");
    engine::stop_instance_locked_inner(&rig.app, None).await.unwrap();
    Arc::try_unwrap(other).ok().unwrap().shutdown().await;
    assert!(failures.is_empty(), "{failures:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn poly_ready_stop_failure_keeps_build_and_retries() {
    ready_stop_failure(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn poly_stop_failure_during_recovery_preserves_both_errors() {
    ready_stop_failure(true).await;
}

async fn ready_stop_failure(during_recovery: bool) {
    use plinth_engines::active;
    use tokio::io::AsyncWriteExt;
    use tokio::time::{timeout, Duration};
    const WAIT: Duration = Duration::from_secs(30);
    const NEW: &str = "0.1.67+deadbeef-cuda13";
    let rig = SplitRig::new().await;
    let (_feed, _env, build, starts) = ready_update(&rig).await;
    let (app, lib, host, handle) = (&rig.app, &rig.lib, &rig.host, &rig.handle);
    let engine = EngineId::Polystrata;
    let count = || fs::read_to_string(&starts).unwrap().lines().count();
    let pointer = || active::read(lib, engine).unwrap();

    // Inject the fault into the replacement at registration and queue Stop only after readiness.
    let recovery = if during_recovery {
        let gate = app.test_gate("engupd.recovery.before_start");
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        fs::write(starts.with_extension("gate"), listener.local_addr().unwrap().port().to_string()).unwrap();
        let task = rig.update();
        let (mut child, _) = timeout(WAIT, listener.accept()).await.unwrap().unwrap();
        fs::remove_file(starts.with_extension("gate")).unwrap();
        child.write_all(b"F").await.unwrap();
        timeout(WAIT, gate.reached()).await.unwrap();
        Some((task, gate))
    } else { None };
    let registered = app.test_gate("workbench.registered");
    let ready = app.test_gate(if during_recovery { "workbench.after_adopt" } else { "workbench.after_start_checked" });
    let task = if let Some((task, gate)) = recovery { gate.open(); task } else { rig.update() };
    timeout(WAIT, registered.reached()).await.unwrap();
    let registry = &rig.layer.registry;
    let alias = registry.list().await.into_iter().map(|r| r.definition.alias)
        .find(|a| a.starts_with("workbench-")).unwrap();
    let runner = registry.runner_handle(&alias).await.unwrap();
    runner.fail_next_job_query_for_tests(Duration::from_secs(7));
    runner.set_stop_confirm_margin_for_tests(Duration::from_millis(200));
    registered.open();
    timeout(WAIT, ready.reached()).await.unwrap();
    let (live, token) = runner.view_with_token();
    assert!(live.is_published());
    let selected = pointer();
    assert_eq!(selected.active, if during_recovery { "0.1.66-cuda13" } else { NEW });
    let stop = engine::stop_instance(app, handle);
    let delayed = engine::stop_instance(app, handle);
    ready.open();
    stop.await.unwrap();
    let result = task.await.unwrap();
    let page = app.instance.lock().unwrap().clone();
    let (pending, current) = runner.view_with_token();
    let route = v1_chat(host.gateway.addr().port(), &alias).await.0;
    eprintln!("STOP_FAILED active={} starts={} state={:?} page={} route={route} model={} result={}",
        pointer().active, count(), pending.state, page.state, result["model"], result["result"]);
    assert_eq!(current, token);
    assert_eq!(pending.pid, live.pid);
    assert_eq!(pending.port, live.port);
    assert!(!pending.is_published());
    assert_eq!(route, 503);
    let expected = if during_recovery { 3 } else { 2 };
    assert_eq!(count(), expected);
    assert_eq!(pointer(), selected);
    assert_eq!(result["outcome"], "failed");
    assert_eq!(result["failed_step"], "stop");
    assert_eq!(result["result"]["code"], "stop_failed");
    assert_eq!(result["active_version"], if during_recovery { "0.1.66" } else { &build.build.version });
    let model = &result["model"];
    assert_eq!(model["stop_failed"], true);
    assert_eq!(model["stopped_by_user"], false);
    assert_eq!(model["restart_error"], during_recovery);
    assert_eq!(model["rolled_back"], during_recovery);
    if during_recovery {
        assert!(model["restart_detail"].as_str().unwrap().contains("fixture replacement launch failed"));
    }
    assert_eq!(page.state, "error");
    let retry = serde_json::to_value(&page).unwrap()["stop_retry"].as_str().unwrap().to_owned();
    assert_eq!(page.message.unwrap().code, Code::StopFailed);
    let owner = host.adopted_run().unwrap();
    assert_eq!(owner.runner_token(), token);
    assert_eq!(page.instance_id, engine::adopted_page_token(&owner));
    assert_eq!(page.pid, live.pid.unwrap());
    assert_eq!(page.alias, alias);
    let delayed_retry = engine::stop_instance(app, handle);
    // Both clicks refer to one displayed failure. Only one may enter cleanup.
    let (a, b) = tokio::join!(
        engine::retry_failed_stop(app, handle, &retry),
        engine::retry_failed_stop(app, handle, &retry),
    );
    assert_ne!(a.is_err(), b.is_err());
    assert_eq!(a.and(b).unwrap_err().coded.code, Code::StopFailed);
    let next = app.instance.lock().unwrap().stop_retry.clone().unwrap();
    assert_ne!(next, retry);
    engine::retry_failed_stop(app, handle, &retry).await.unwrap();
    assert_eq!(app.instance.lock().unwrap().stop_retry.as_ref(), Some(&next));
    assert_eq!(count(), expected);

    // Retry only this failed generation. A delayed Stop must not retarget its successor.
    timeout(WAIT, async {
        loop {
            let current = app.instance.lock().unwrap().stop_retry.clone().unwrap();
            let Err(e) = engine::retry_failed_stop(app, handle, &current).await else { break };
            assert_eq!(e.coded.code, Code::StopFailed);
            assert_eq!(host.adopted_run().as_ref(), Some(&owner));
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }).await.unwrap();
    assert!(runner.view().pid.is_none());
    assert!(host.adopted_run().is_none());
    assert_eq!(app.instance.lock().unwrap().state, "stopped");
    assert!(app.instance.lock().unwrap().stop_retry.is_none());
    rig.start(None).await.unwrap();
    let successor = host.adopted_run().unwrap();
    assert_ne!(successor.runner_token(), token);
    engine::retry_failed_stop(app, handle, &next).await.unwrap();
    delayed.await.unwrap();
    delayed_retry.await.unwrap();
    assert_eq!(host.adopted_run(), Some(successor));
    assert_eq!(count(), expected + 1);
    assert_eq!(pointer(), selected);
    assert_eq!(desktop_turn(app, handle, "successor").await, "ok");
    engine::stop_instance_locked_inner(app, None).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn poly_restart_failure_and_stop() {
    use plinth_engines::active;
    use tokio::io::AsyncWriteExt;
    use tokio::time::{timeout, Duration};
    const WAIT: Duration = Duration::from_secs(30);
    const OLD: &str = "0.1.66-cuda13";
    const NEW: &str = "0.1.67+deadbeef-cuda13";
    let rig = SplitRig::new().await;
    let (_feed, _env, build, starts) = ready_update(&rig).await;
    let (app, lib, host, handle) = (&rig.app, &rig.lib, &rig.host, &rig.handle);
    let engine = EngineId::Polystrata;
    let count = || fs::read_to_string(&starts).unwrap().lines().count();
    let pointer = || active::read(lib, engine).unwrap();
    let update = || rig.update();

    // Hold the real replacement child before it listens. Record Stop either
    // while it is alive or after its launch error has reached resume.
    for early in [true, false] {
        let before = count();
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        fs::write(starts.with_extension("gate"), listener.local_addr().unwrap().port().to_string()).unwrap();
        let failed = app.test_gate("workbench.resume_failed");
        let task = update();
        let (mut child, _) = timeout(WAIT, listener.accept()).await.unwrap().unwrap();
        fs::remove_file(starts.with_extension("gate")).unwrap();
        assert_eq!(pointer().active, NEW);
        let mut stop = early.then(|| engine::stop_instance(app, handle));
        child.write_all(b"F").await.unwrap();
        timeout(WAIT, failed.reached()).await.unwrap();
        if !early { stop = Some(engine::stop_instance(app, handle)); }
        failed.open();
        stop.unwrap().await.unwrap();
        let result = task.await.unwrap();
        let active = pointer().active;
        eprintln!("OVERLAP early={early} active={active} starts={} running={} outcome={} model={}",
            count() - before, host.running().is_some(), result["outcome"], result["model"]);
        assert!(host.running().is_none());
        assert_eq!(count() - before, 1);
        assert_eq!(active, OLD);
        assert_eq!(result["outcome"], "failed");
        assert_eq!(result["failed_step"], "restart");
        assert_eq!(result["model"]["stopped_by_user"], true);
        assert_eq!(result["model"]["restart_error"], true);
        assert!(result["model"]["restart_detail"].as_str().unwrap().contains("fixture replacement launch failed"));
        assert_eq!(result["model"]["rolled_back"], true);
        assert_eq!(result["active_version"], "0.1.66");
        rig.start(None).await.unwrap();
        assert_eq!(host.running().unwrap().build.version, "0.1.66");
        assert_eq!(count() - before, 2);
    }

    // Stop before the replacement is spawned is a pure cancellation.
    let before = count();
    let registered = app.test_gate("workbench.registered");
    let task = update();
    timeout(WAIT, registered.reached()).await.unwrap();
    let stop = engine::stop_instance(app, handle);
    registered.open();
    stop.await.unwrap();
    let cancelled = task.await.unwrap();
    eprintln!("PURE_STOP active={} starts={} model={}", pointer().active, count() - before, cancelled["model"]);
    assert_eq!(pointer().active, NEW);
    assert_eq!(count(), before);
    assert!(host.running().is_none());
    assert_eq!(cancelled["model"]["restart_error"], false);
    assert_eq!(cancelled["model"]["stopped_by_user"], true);

    for case in ["ordinary", "restore_error", "reselected", "after_restore", "successor", "stop_ready", "success"] {
        active::write(lib, engine, OLD, None, "fixture").unwrap();
        rig.start(None).await.unwrap();
        let before = count();
        let blocker = lib.engines_dir(engine).join("active.json.tmp");
        let mut chosen = None;
        let mut successor = None;
        let result = if case == "success" {
            update().await.unwrap()
        } else if case == "stop_ready" {
            let ready = app.test_gate("workbench.after_start_checked");
            let task = update();
            timeout(WAIT, ready.reached()).await.unwrap();
            let stop = engine::stop_instance(app, handle);
            ready.open();
            stop.await.unwrap();
            task.await.unwrap()
        } else {
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            fs::write(starts.with_extension("gate"), listener.local_addr().unwrap().port().to_string()).unwrap();
            let restore = app.test_gate(if case == "after_restore" { "engupd.recovery.before_start" } else { "engupd.before_restore" });
            let task = update();
            let (mut child, _) = timeout(WAIT, listener.accept()).await.unwrap().unwrap();
            fs::remove_file(starts.with_extension("gate")).unwrap();
            child.write_all(b"F").await.unwrap();
            timeout(WAIT, restore.reached()).await.unwrap();
            match case {
                "restore_error" => {
                    engine::stop_instance(app, handle).await.unwrap();
                    fs::create_dir(&blocker).unwrap();
                }
                "reselected" | "after_restore" => {
                    // Even a new selection of the same directory belongs to its writer.
                    assert_eq!(pointer().active, if case == "after_restore" { OLD } else { NEW });
                    chosen = Some(active::write(lib, engine, NEW, None, "explicit user selection").unwrap());
                }
                "successor" => {
                    rig.start(None).await.unwrap();
                    successor = host.adopted_run();
                    assert!(successor.is_some());
                }
                _ => {}
            }
            restore.open();
            task.await.unwrap()
        };
        let m = &result["model"];
        eprintln!("CASE {case} active={} starts={} running={} outcome={} model={m}",
            pointer().active, count() - before, host.running().is_some(), result["outcome"]);
        assert_eq!(count() - before, if matches!(case, "ordinary" | "successor") { 2 } else { 1 });
        assert_eq!(pointer().active, if case == "ordinary" { OLD } else { NEW });
        assert_eq!(host.running().is_some(), matches!(case, "ordinary" | "successor" | "success"));
        if matches!(case, "success" | "stop_ready") {
            assert_eq!(m["restart_error"], false);
            assert_eq!(m["restarted"], case == "success");
            if case == "stop_ready" { assert_eq!(m["stopped_by_user"], true); }
        } else {
            assert_eq!(result["outcome"], "failed");
            assert_eq!(m["restart_error"], true);
            assert!(m["restart_detail"].as_str().unwrap().contains("fixture replacement launch failed"));
            assert_eq!(m["rollback_failed"], case != "ordinary");
            if case == "ordinary" {
                assert_eq!(m["old_build_restarted"], true);
                assert_eq!(host.running().unwrap().build.version, "0.1.66");
            } else {
                assert!(m["rollback_error"].as_str().is_some_and(|s| !s.is_empty()));
                assert_eq!(result["active_version"], build.build.version);
            }
        }
        if case == "restore_error" {
            assert_eq!(m["stopped_by_user"], true);
            fs::remove_dir(&blocker).unwrap();
        }
        if let Some(selected) = chosen { assert_eq!(pointer(), selected); }
        if let Some(ad) = successor { assert_eq!(host.adopted_run(), Some(ad)); }
        if host.running().is_some() {
            assert_eq!(desktop_turn(app, handle, case).await, "ok");
            engine::stop_instance_locked_inner(app, None).await.unwrap();
        }
    }
}

fn shard_reads(log: &[(PathBuf, u64)], shard: &Path) -> (u64, u64) {
    log.iter()
        .filter(|(p, _)| p == shard || p.canonicalize().ok() == shard.canonicalize().ok())
        .fold((0, 0), |(n, bytes), (_, b)| (n + 1, bytes + b))
}

async fn drive_routed_start_with_counts(rig: &SplitRig, approved_shards: Option<&[Value]>) -> (Vec<Vec<(PathBuf, u64)>>, Result<(), UiErr>) {
    let gates = [
        "workbench.after_initial_resolve",
        "workbench.after_start_checked",
        "workbench.after_post_resolve",
        "workbench.after_adopt",
    ]
    .map(|point| rig.app.test_gate(point));
    plinth_engines::instances::identity::begin_content_read_log();
    let app = rig.app.clone();
    let handle = rig.handle.clone();
    let id = rig.id.clone();
    let approved = rig.approved.clone();
    let shards = approved_shards.map(|s| s.to_vec());
    let task = tokio::spawn(async move {
        engine::start_instance_approved_checked(
            &app, &handle, "local/split", "model-00001-of-00002.gguf", "polystrata",
            json!({"preset": "low_vram", "extra_args": ["--threads", "3"]}),
            None, Some(approved), None, Some(&id), shards.as_deref(),
        )
        .await
    });
    let mut stages = Vec::new();
    for gate in gates {
        tokio::time::timeout(std::time::Duration::from_secs(30), gate.reached())
            .await
            .expect("routed start reached a counting stage");
        stages.push(plinth_engines::instances::identity::take_content_read_log());
        gate.open();
    }
    let result = tokio::time::timeout(std::time::Duration::from_secs(30), task)
        .await
        .expect("routed start joins")
        .expect("task joins");
    plinth_engines::instances::identity::end_content_read_log();
    (stages, result)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn routed_split_start_counts_one_full_read_per_shard_without_approved_shards() {
    let rig = SplitRig::new().await;
    let size1 = fs::metadata(&rig.shard1).unwrap().len();
    let size2 = fs::metadata(&rig.shard2).unwrap().len();
    let (stages, result) = drive_routed_start_with_counts(&rig, None).await;
    result.unwrap_or_else(|u| panic!("{}", u.english()));
    assert_eq!(stages.len(), 4);
    for (index, stage) in stages.iter().enumerate() {
        let (c1, b1) = shard_reads(stage, &rig.shard1);
        let (c2, b2) = shard_reads(stage, &rig.shard2);
        eprintln!(
            "509_FIX_READ_COUNTS approved=none stage={index} shard1=({c1},{b1}) shard2=({c2},{b2}) total_files={} total_bytes={}",
            stage.len(), stage.iter().map(|(_, b)| *b).sum::<u64>()
        );
    }
    for (index, stage) in stages.iter().enumerate() {
        let (c1, b1) = shard_reads(stage, &rig.shard1);
        let (c2, b2) = shard_reads(stage, &rig.shard2);
        if index == 0 {
            assert_eq!((c1, b1), (1, size1), "first stage hashes shard 1 once");
            assert_eq!((c2, b2), (1, size2), "first stage hashes shard 2 once");
        } else {
            assert_eq!((c1, b1), (0, 0), "stage {index} must only recheck shard 1");
            assert_eq!((c2, b2), (0, 0), "stage {index} must only recheck shard 2");
        }
    }
    assert!(rig.host.adopted_run().is_some());
    engine::stop_instance_locked_inner(&rig.app, None).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn routed_split_start_counts_one_full_read_per_shard_with_approved_shards() {
    let rig = SplitRig::new().await;
    let size1 = fs::metadata(&rig.shard1).unwrap().len();
    let size2 = fs::metadata(&rig.shard2).unwrap().len();
    let (stages, result) = drive_routed_start_with_counts(&rig, Some(&rig.approved_shards)).await;
    result.unwrap_or_else(|u| panic!("{}", u.english()));
    for (index, stage) in stages.iter().enumerate() {
        let (c1, b1) = shard_reads(stage, &rig.shard1);
        let (c2, b2) = shard_reads(stage, &rig.shard2);
        eprintln!(
            "509_FIX_READ_COUNTS approved=explicit stage={index} shard1=({c1},{b1}) shard2=({c2},{b2}) total_files={} total_bytes={}",
            stage.len(), stage.iter().map(|(_, b)| *b).sum::<u64>()
        );
    }
    for (index, stage) in stages.iter().enumerate() {
        let (c1, b1) = shard_reads(stage, &rig.shard1);
        let (c2, b2) = shard_reads(stage, &rig.shard2);
        if index == 0 {
            assert_eq!((c1, b1), (1, size1), "approved verification hashes shard 1 once");
            assert_eq!((c2, b2), (1, size2), "approved verification hashes shard 2 once");
        } else {
            assert_eq!((c1, b1), (0, 0), "stage {index} must only recheck shard 1");
            assert_eq!((c2, b2), (0, 0), "stage {index} must only recheck shard 2");
        }
    }
    assert!(rig.host.adopted_run().is_some());
    engine::stop_instance_locked_inner(&rig.app, None).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn routed_split_start_refuses_same_size_same_mtime_replacement_after_prepare() {
    let rig = SplitRig::new().await;
    let before_count = rig.layer.registry.list().await.len();
    let gate = rig.app.test_gate("workbench.registered");
    let app = rig.app.clone();
    let handle = rig.handle.clone();
    let id = rig.id.clone();
    let approved = rig.approved.clone();
    let task = tokio::spawn(async move {
        engine::start_instance_approved_checked(
            &app, &handle, "local/split", "model-00001-of-00002.gguf", "polystrata",
            json!({"preset": "low_vram"}),
            None, Some(approved), None, Some(&id), None,
        )
        .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(20), gate.reached())
        .await
        .expect("start paused after registration");
    // Replace shard 2 in place with equal-length bytes and restore its exact mtime.
    let meta = fs::metadata(&rig.shard2).unwrap();
    let old_time = meta.modified().unwrap();
    let mut changed = fs::read(&rig.shard2).unwrap();
    *changed.last_mut().unwrap() ^= 0x55;
    fs::write(&rig.shard2, &changed).unwrap();
    fs::File::options().write(true).open(&rig.shard2).unwrap().set_modified(old_time).unwrap();
    assert_eq!(fs::metadata(&rig.shard2).unwrap().len(), meta.len());
    assert_eq!(fs::metadata(&rig.shard2).unwrap().modified().unwrap(), old_time);
    gate.open();
    let err = tokio::time::timeout(std::time::Duration::from_secs(20), task)
        .await
        .expect("start joins")
        .expect("task joins")
        .expect_err("changed content must refuse");
    assert_eq!(err.coded.code, Code::InstanceInvalid, "{}", err.english());
    assert!(rig.host.adopted_run().is_none());
    assert!(rig.host.running().is_none());
    assert_eq!(rig.layer.registry.list().await.len(), before_count);
    assert!(rig.app.instance.lock().unwrap().state != "running");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn routed_split_start_refuses_post_approval_change_and_accepts_restored_content() {
    let rig = SplitRig::new().await;
    let meta = fs::metadata(&rig.shard2).unwrap();
    let old_time = meta.modified().unwrap();
    let original = fs::read(&rig.shard2).unwrap();
    let mut changed = original.clone();
    *changed.last_mut().unwrap() ^= 0x55;
    fs::write(&rig.shard2, &changed).unwrap();
    fs::File::options().write(true).open(&rig.shard2).unwrap().set_modified(old_time).unwrap();
    let err = rig.start(Some(&rig.approved_shards)).await.expect_err("post-approval replacement must refuse before start");
    assert!(matches!(err.coded.code, Code::PlanInputChanged | Code::QengNeedsConvert), "{}", err.english());
    assert!(rig.host.adopted_run().is_none() && rig.host.running().is_none());
    fs::write(&rig.shard2, &original).unwrap();
    fs::File::options().write(true).open(&rig.shard2).unwrap().set_modified(old_time).unwrap();
    rig.start(Some(&rig.approved_shards)).await.unwrap_or_else(|u| panic!("{}", u.english()));
    assert!(rig.host.adopted_run().is_some());
    engine::stop_instance_locked_inner(&rig.app, None).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn routed_split_start_reports_unreadable_shard_without_starting() {
    let rig = SplitRig::new().await;
    let before_count = rig.layer.registry.list().await.len();
    let gate = rig.app.test_gate("workbench.registered");
    let app = rig.app.clone();
    let handle = rig.handle.clone();
    let id = rig.id.clone();
    let approved = rig.approved.clone();
    let task = tokio::spawn(async move {
        engine::start_instance_approved_checked(
            &app, &handle, "local/split", "model-00001-of-00002.gguf", "polystrata",
            json!({"preset": "low_vram"}),
            None, Some(approved), None, Some(&id), None,
        )
        .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(20), gate.reached())
        .await
        .expect("start paused after registration");
    fs::remove_file(&rig.shard2).unwrap();
    fs::create_dir(&rig.shard2).unwrap();
    gate.open();
    let err = tokio::time::timeout(std::time::Duration::from_secs(20), task)
        .await
        .expect("start joins")
        .expect("task joins")
        .expect_err("unreadable shard must refuse");
    assert_eq!(err.coded.code, Code::InstanceInvalid, "{}", err.english());
    assert!(rig.host.adopted_run().is_none() && rig.host.running().is_none());
    assert_eq!(rig.layer.registry.list().await.len(), before_count);
}
