//! The current test binary is also the sidecar. Real jobs, sockets and runner gates,
//! with a synthetic health response and an echo in place of model inference.
use axum::{
    body::Bytes,
    http::{HeaderMap, StatusCode},
    routing::{get, post},
    Router,
};
use plinth_engines::{
    contract::{
        fake::FakeEngine, Capabilities, ContractResult, DeviceSet, Engine, EngineBuild,
        EngineManifest, Fut, Health, LaunchSpec, ModelFormat, ModelRef, Prepared, StopPlan,
    },
    gateway::{
        AudioKind::{self, Speech, Transcriptions},
        AudioHostControl, Gateway, GatewayConfig,
    },
    hardware::HardwareFacts,
    library::Library,
    port::PortRegistry,
    runner::{InstanceView, LaunchRequest},
    types::{LaunchOptions, Preset, PresetId},
};
use std::{
    future::IntoFuture,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::{sleep, timeout},
};

const ASR: &str = "/v1/audio/transcriptions";
const TTS: &str = "/v1/audio/speech";
const WAIT: Duration = Duration::from_secs(10);

async fn until(f: impl Fn() -> bool) {
    timeout(WAIT, async {
        while !f() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("timed out");
}

#[tokio::test]
#[ignore = "spawned by InstanceRunner"]
async fn sidecar() {
    let port: u16 = std::env::var("FIXTURE_PORT").unwrap().parse().unwrap();
    let dir = PathBuf::from(std::env::var_os("FIXTURE_DIR").unwrap());
    let path = std::env::var("FIXTURE_ROUTE").unwrap();
    if std::env::var_os("FIXTURE_UNBOUND").is_some() {
        std::future::pending::<()>().await;
    }
    let listener = TcpListener::bind(("127.0.0.1", port)).await.unwrap();
    std::fs::write(dir.join("started"), port.to_string()).unwrap();
    let root = dir.clone();
    let body_dir = dir.clone();
    let app = Router::new()
        .route(
            "/health",
            get(move || async move {
                if root.join("loading").exists() {
                    return (StatusCode::SERVICE_UNAVAILABLE, "loading");
                }
                if root.join("fail").exists() {
                    return (
                        StatusCode::SERVICE_UNAVAILABLE,
                        r#"{"reason":"unknown voice from engine"}"#,
                    );
                }
                (StatusCode::OK, "ready")
            }),
        )
        .route(
            &path,
            post(move |headers: HeaderMap, body: Bytes| async move {
                assert!(!headers.contains_key("authorization") && !headers.contains_key("cookie"));
                std::fs::write(body_dir.join("received"), &body).unwrap();
                if body_dir.join("hold").exists() {
                    until(|| !body_dir.join("hold").exists()).await;
                }
                body
            }),
        );
    tokio::select! {
        _ = axum::serve(listener, app).into_future() => panic!("server exited"),
        _ = async { while !dir.join("release").exists() { sleep(Duration::from_millis(10)).await; } } => {}
    }
    // Keep the original child alive while another process takes over its port.
    std::fs::write(dir.join("released"), b"").unwrap();
    until(|| dir.join("crash").exists()).await;
    std::process::exit(17);
}

struct Fixture(FakeEngine, PathBuf, AudioKind);

impl Engine for Fixture {
    fn manifest(&self) -> &EngineManifest {
        self.0.manifest()
    }
    fn capabilities(&self, b: &EngineBuild, h: &HardwareFacts) -> Capabilities {
        if self.2 == Speech {
            Capabilities::unknown()
        } else {
            self.0.capabilities(b, h)
        }
    }
    fn device_set(&self, p: &Prepared, h: &HardwareFacts) -> DeviceSet {
        self.0.device_set(p, h)
    }
    fn launch(
        &self,
        p: &Prepared,
        preset: &Preset,
        h: &HardwareFacts,
        port: u16,
    ) -> ContractResult<LaunchSpec> {
        let mut spec = self.0.launch(p, preset, h, port)?;
        spec.args = vec![
            "--exact".into(),
            "sidecar".into(),
            "--ignored".into(),
            "--nocapture".into(),
        ];
        spec.env.insert("FIXTURE_PORT".into(), port.to_string());
        spec.env
            .insert("FIXTURE_DIR".into(), self.1.to_string_lossy().into_owned());
        spec.env.insert(
            "FIXTURE_ROUTE".into(),
            if self.2 == Speech { TTS } else { ASR }.into(),
        );
        if self.1.join("retry").exists() {
            if !self.1.join("first").exists() {
                std::fs::write(self.1.join("first"), b"").unwrap();
                spec.env.insert("FIXTURE_UNBOUND".into(), "1".into());
            } else {
                std::fs::write(self.1.join("retried"), b"").unwrap();
            }
        }
        Ok(spec)
    }
    fn health<'a>(&'a self, spec: &'a LaunchSpec) -> Fut<'a, Health> {
        if spec.env.contains_key("FIXTURE_UNBOUND") {
            return Box::pin(async { Health::ready("/health") });
        }
        self.0.health(spec)
    }
    fn stop(&self, _: &LaunchSpec) -> Option<StopPlan> {
        None
    }
}

async fn start(
    gw: &Gateway,
    ports: &Arc<PortRegistry>,
    dir: &Path,
    kind: AudioKind,
) -> plinth_engines::Result<InstanceView> {
    start_control(&mut gw.audio_host_control(kind), ports, dir, kind).await
}

async fn start_control(
    control: &mut AudioHostControl,
    ports: &Arc<PortRegistry>,
    dir: &Path,
    kind: AudioKind,
) -> plinth_engines::Result<InstanceView> {
    std::fs::create_dir_all(dir).unwrap();
    let engine = Fixture(
        FakeEngine::new(std::env::current_exe().unwrap()),
        dir.to_owned(),
        kind,
    );
    let prepared = Prepared {
        build: engine.manifest().resolve(dir).unwrap(),
        model: ModelRef {
            name: "unlisted".into(),
            format: ModelFormat::SherpaOnnx,
            files: vec![dir.to_owned()],
            companions: vec![],
            total_bytes: 0,
        },
        options: LaunchOptions {
            alias: Some("explicit".into()),
            ..Default::default()
        },
        artifacts: Default::default(),
        fingerprint: "0".repeat(64),
    };
    let preset = Preset {
        id: PresetId::Balanced,
        label: "".into(),
        summary: "".into(),
    };
    let hw = HardwareFacts {
        gpus: vec![],
        ram_total_bytes: 1 << 30,
        ram_free_bytes: None,
    };
    let model = dir.join("model");
    let locks = if model.exists() {
        vec![plinth_engines::mtp::start_lock(&model).unwrap()]
    } else {
        vec![]
    };
    let mut request = LaunchRequest::new(Arc::new(engine), &prepared, &preset, &hw, locks, "fake");
    request.poll_interval = Some(Duration::from_millis(20));
    request.ready_timeout = Some(WAIT);
    let started = control
        .start(Library::new(dir.join("lib")), ports.clone(), request)
        .await?;
    assert_eq!(started.warnings.len(), if kind == Speech { 2 } else { 0 });
    Ok(started.view)
}

async fn setup() -> (Gateway, Arc<PortRegistry>, tempfile::TempDir) {
    let gw = Gateway::start(GatewayConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    })
    .await
    .unwrap();
    (
        gw,
        Arc::new(PortRegistry::new()),
        tempfile::tempdir().unwrap(),
    )
}

fn send(gw: &Gateway, path: &str) -> reqwest::RequestBuilder {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(WAIT)
        .build()
        .unwrap()
        .post(format!("http://{}{path}", gw.addr()))
        .bearer_auth("discard")
        .header("cookie", "discard")
        .header("content-type", "application/json")
        .body(r#"{"model":"unlisted","voice":"explicit","input":"private"}"#)
}

#[tokio::test]
async fn independent_hosts_and_engine_refusal() {
    let (gw, ports, tmp) = setup().await;
    let a = tmp.path().join("asr");
    let b = tmp.path().join("tts");
    std::fs::create_dir(&b).unwrap();
    assert_eq!(send(&gw, TTS).send().await.unwrap().status(), 404);
    let asr = start(&gw, &ports, &a, Transcriptions).await.unwrap();
    assert_eq!(asr.engine_alias.as_deref(), Some("explicit"));
    std::fs::write(b.join("fail"), b"").unwrap();
    let err = start(&gw, &ports, &b, Speech).await.unwrap_err();
    assert!(
        err.to_string().contains("unknown voice from engine"),
        "{err}"
    );
    assert_eq!(ports.len(), 1);
    assert_eq!(send(&gw, TTS).send().await.unwrap().status(), 503);
    std::fs::remove_file(b.join("fail")).unwrap();
    let tts = start(&gw, &ports, &b, Speech).await.unwrap();
    assert_ne!(asr.pid, tts.pid);
    assert_ne!(asr.port, tts.port);
    assert!(start(&gw, &ports, &b, Speech).await.is_err());
    assert!(gw.set_audio_hosts(None, None).is_err());
    for path in [ASR, TTS] {
        let response = send(&gw, path).send().await.unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(
            response.text().await.unwrap(),
            r#"{"model":"unlisted","voice":"explicit","input":"private"}"#
        );
    }
    gw.stop_audio_host(Transcriptions).await.unwrap();
    assert_eq!(send(&gw, ASR).send().await.unwrap().status(), 503);
    assert_eq!(send(&gw, TTS).send().await.unwrap().status(), 200);
    gw.stop_audio_host(Speech).await.unwrap();
    assert!(ports.is_empty());
    assert_eq!(send(&gw, TTS).send().await.unwrap().status(), 404);
    gw.shutdown().await;
}

#[tokio::test]
async fn live_port_replacement_receives_no_bytes_and_survives_stop() {
    replacement_receives_no_bytes("127.0.0.1").await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn mapped_port_replacement_receives_no_bytes_and_survives_stop() {
    replacement_receives_no_bytes("::ffff:127.0.0.1").await;
}

async fn replacement_receives_no_bytes(address: &str) {
    let (gw, ports, tmp) = setup().await;
    let d = tmp.path();
    let view = start(&gw, &ports, d, Speech).await.unwrap();
    let port = view.port.unwrap();
    let (attached, _, _dir) = setup().await;
    attached.set_audio_hosts(None, Some(port)).unwrap();
    std::fs::write(d.join("release"), b"").unwrap();
    until(|| d.join("released").exists()).await;
    let foreign = TcpListener::bind((address, port)).await.unwrap();
    for gateway in [&gw, &attached] {
        let request = tokio::spawn(send(gateway, TTS).send());
        let (mut socket, _) = timeout(WAIT, foreign.accept()).await.unwrap().unwrap();
        let mut received = Vec::new();
        timeout(WAIT, socket.read_to_end(&mut received))
            .await
            .unwrap()
            .unwrap();
        assert!(received.is_empty(), "unexpected bytes: {}", received.len());
        assert_eq!(request.await.unwrap().unwrap().status(), 502);
    }
    attached.set_audio_hosts(None, None).unwrap();
    attached.shutdown().await;
    assert!(ports.is_reserved(port));
    gw.stop_audio_host(Speech).await.unwrap();
    assert!(ports.is_empty());
    let _client = TcpStream::connect(foreign.local_addr().unwrap())
        .await
        .unwrap();
    timeout(WAIT, foreign.accept()).await.unwrap().unwrap();
    gw.shutdown().await;
}

#[tokio::test]
async fn crash_revoke_and_slow_upload_cannot_retarget() {
    let (gw, ports, tmp) = setup().await;
    let d = tmp.path();
    let first = start(&gw, &ports, d, Speech).await.unwrap();
    let mut upload = TcpStream::connect(gw.addr()).await.unwrap();
    upload
        .write_all(
            format!(
                "POST {TTS} HTTP/1.1\r\nHost: {}\r\nContent-Length: 3\r\nConnection: close\r\n\r\n",
                gw.addr()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    until(|| gw.activity().in_flight == 1).await;
    for flag in ["release", "crash"] {
        std::fs::write(d.join(flag), b"").unwrap();
    }
    until(|| ports.is_empty()).await;
    timeout(WAIT, async {
        while send(&gw, TTS).send().await.unwrap().status() != 404 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let next = d.join("next");
    let successor = start(&gw, &ports, &next, Speech).await.unwrap();
    assert_ne!(first.run_dir, successor.run_dir);
    upload.write_all(b"old").await.unwrap();
    let mut out = Vec::new();
    timeout(WAIT, upload.read_to_end(&mut out))
        .await
        .unwrap()
        .unwrap();
    assert!(out.starts_with(b"HTTP/1.1 503"));
    assert!(!next.join("received").exists());
    assert_eq!(send(&gw, TTS).send().await.unwrap().status(), 200);
    gw.shutdown().await;
    assert!(ports.is_empty());
}

#[tokio::test]
async fn cancelled_start_never_publishes_or_leaves_a_child() {
    let (gw, ports, tmp) = setup().await;
    for stop in [true, false] {
        let dir = tmp.path().join(stop.to_string());
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("loading"), b"").unwrap();
        let mut future = Box::pin(start(&gw, &ports, &dir, Speech));
        tokio::select! {
            r = &mut future => panic!("published while loading: {r:?}"),
            _ = until(|| dir.join("started").exists()) => {}
        }
        assert_eq!(send(&gw, TTS).send().await.unwrap().status(), 404);
        if stop {
            let (r, s) = tokio::join!(future, gw.stop_audio_host(Speech));
            assert!(r.unwrap_err().to_string().contains("cancelled"));
            s.unwrap();
        } else {
            drop(future);
        }
        until(|| ports.is_empty()).await;
        let port: u16 = std::fs::read_to_string(dir.join("started"))
            .unwrap()
            .parse()
            .unwrap();
        assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err());
    }
    start(&gw, &ports, tmp.path(), Transcriptions)
        .await
        .unwrap();
    drop(gw);
    until(|| ports.is_empty()).await;
}

#[tokio::test]
async fn cancel_and_drain() {
    let (gw, ports, tmp) = setup().await;
    let d = tmp.path();
    start(&gw, &ports, d, Speech).await.unwrap();
    std::fs::write(d.join("hold"), b"").unwrap();
    let first = tokio::spawn(send(&gw, TTS).send());
    until(|| d.join("received").exists()).await;
    first.abort();
    let _ = first.await;
    until(|| gw.activity().in_flight == 0).await;
    std::fs::remove_file(d.join("received")).unwrap();
    let second = tokio::spawn(send(&gw, TTS).send());
    until(|| d.join("received").exists()).await;
    assert_eq!(gw.activity().in_flight, 1);
    let shutdown = tokio::spawn(gw.shutdown());
    sleep(Duration::from_millis(75)).await;
    assert!(!shutdown.is_finished());
    std::fs::remove_file(d.join("hold")).unwrap();
    assert_eq!(second.await.unwrap().unwrap().status(), 200);
    shutdown.await.unwrap();
    assert!(ports.is_empty());
}

#[tokio::test]
async fn proof_retry_keeps_the_original_model_lock() {
    let (gw, ports, tmp) = setup().await;
    let d = tmp.path();
    std::fs::write(d.join("retry"), b"").unwrap();
    std::fs::write(d.join("model"), b"fixture").unwrap();
    start(&gw, &ports, d, Speech).await.unwrap();
    assert!(d.join("retried").exists());
    assert_eq!(send(&gw, TTS).send().await.unwrap().status(), 200);
    let locked = plinth_engines::mtp::maintenance_lock(&d.join("model")).is_err();
    gw.stop_audio_host(Speech).await.unwrap();
    assert!(ports.is_empty());
    assert!(plinth_engines::mtp::maintenance_lock(&d.join("model")).is_ok());
    assert!(
        locked,
        "maintenance obtained the running retry's model lock"
    );
    gw.shutdown().await;
}

#[tokio::test]
async fn dropping_stop_does_not_discard_pending_cleanup() {
    let (gw, ports, tmp) = setup().await;
    let d = tmp.path();
    std::fs::write(d.join("model"), b"fixture").unwrap();
    start(&gw, &ports, d, Speech).await.unwrap();
    // This current-thread runtime cannot run the watcher between these polls.
    let mut first = Box::pin(gw.stop_audio_host(Speech));
    assert!(futures_util::poll!(&mut first).is_pending());
    drop(first);
    assert!(plinth_engines::mtp::maintenance_lock(&d.join("model")).is_err());
    let mut retry = Box::pin(gw.stop_audio_host(Speech));
    assert!(
        futures_util::poll!(&mut retry).is_pending(),
        "stop forgot the owner"
    );
    retry.await.unwrap();
    assert!(ports.is_empty());
    assert!(plinth_engines::mtp::maintenance_lock(&d.join("model")).is_ok());
    start(&gw, &ports, d, Speech).await.unwrap();
    assert_eq!(send(&gw, TTS).send().await.unwrap().status(), 200);
    gw.shutdown().await;
}

#[tokio::test]
async fn ipv6_loopback_cannot_replace_an_ipv4_route() {
    let (gw, _, _tmp) = setup().await;
    let v6 = TcpListener::bind("[::1]:0").await.unwrap();
    let bad = v6.local_addr().unwrap().port();
    let mut v4 = TcpListener::bind("127.0.0.1:0").await.unwrap();
    if v4.local_addr().unwrap().port() == bad {
        v4 = TcpListener::bind("127.0.0.1:0").await.unwrap();
    }
    let old = v4.local_addr().unwrap().port();
    let app = Router::new().route(TTS, post(|| async { "kept" }));
    let server = tokio::spawn(axum::serve(v4, app).into_future());
    gw.set_audio_hosts(None, Some(old)).unwrap();
    assert!(gw.set_audio_hosts(Some(old), Some(bad)).is_err());
    assert_eq!(send(&gw, ASR).send().await.unwrap().status(), 503);
    assert_eq!(
        send(&gw, TTS).send().await.unwrap().text().await.unwrap(),
        "kept"
    );
    server.abort();
    gw.shutdown().await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn mapped_loopback_requires_the_exact_accepted_connection() {
    let (gw, _, _tmp) = setup().await;
    let listener = TcpListener::bind("[::ffff:127.0.0.1]:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    gw.set_audio_hosts(None, Some(port)).unwrap();
    let app = Router::new().route(TTS, post(|| async { "mapped" }));
    let server = tokio::spawn(axum::serve(listener, app).into_future());
    let response = send(&gw, TTS).send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.text().await.unwrap(), "mapped");
    server.abort();
    gw.shutdown().await;
}

#[tokio::test]
async fn detached_audio_loading_does_not_hold_the_desktop_slot() {
    let (gw, ports, tmp) = setup().await;
    start(&gw, &ports, &tmp.path().join("asr"), Transcriptions).await.unwrap();
    let slot = tokio::sync::Mutex::new(gw);
    let dir = tmp.path().join("tts");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("loading"), b"").unwrap();
    let mut control = slot.lock().await.audio_host_control(Speech);
    let mut pending = Box::pin(start_control(&mut control, &ports, &dir, Speech));
    tokio::select! {
        r = &mut pending => panic!("published while loading: {r:?}"),
        _ = until(|| dir.join("started").exists()) => {}
    }
    let (stop, sibling) = {
        let gw = slot.try_lock().expect("status must not queue behind readiness");
        assert!(gw.audio_status().transcriptions.ready);
        assert!(!gw.audio_status().speech.ready);
        (gw.audio_host_control(Speech), send(&gw, ASR))
    };
    assert_eq!(sibling.send().await.unwrap().status(), 200);
    let (result, stopped) = timeout(Duration::from_secs(3), async {
        tokio::join!(pending, stop.stop())
    }).await.unwrap();
    stopped.unwrap();
    assert!(result.unwrap_err().to_string().contains("cancelled"));
    assert_eq!(ports.len(), 1);
    assert!(!slot.lock().await.audio_status().speech.ready);
    drop(slot);
    until(|| ports.is_empty()).await;
}

#[tokio::test]
async fn detached_audio_cannot_cross_stop_or_gateway_generation() {
    let (gw, ports, tmp) = setup().await;
    let mut stale = gw.audio_host_control(Speech);
    gw.stop_audio_host(Speech).await.unwrap();
    assert!(start_control(&mut stale, &ports, tmp.path(), Speech).await.is_err());
    assert!(!tmp.path().join("started").exists());
    let mut first = gw.audio_host_control(Speech);
    start_control(&mut first, &ports, tmp.path(), Speech).await.unwrap();
    assert!(first.published_on(&gw));
    let (next, other_ports, other) = setup().await;
    start(&next, &other_ports, other.path(), Speech).await.unwrap();
    assert!(!first.published_on(&next));
    drop(gw);
    until(|| ports.is_empty()).await;
    assert!(first.stop().await.is_err());
    assert_eq!(send(&next, TTS).send().await.unwrap().status(), 200);
    next.shutdown().await;
    assert!(other_ports.is_empty());
}

#[tokio::test]
async fn library_switch_requires_explicit_managed_stop_and_protects_successor() {
    let (gw, ports, tmp) = setup().await;
    let old = tmp.path().join("old");
    let new = tmp.path().join("new");
    std::fs::create_dir(&old).unwrap();
    std::fs::write(old.join("user"), b"unchanged").unwrap();
    std::fs::write(old.join("loading"), b"").unwrap();
    let mut pending = Box::pin(start(&gw, &ports, &old, Speech));
    tokio::select! {
        r = &mut pending => panic!("early launch: {r:?}"),
        _ = until(|| old.join("started").exists()) => {}
    }
    assert!(gw.managed_audio_busy());
    std::fs::remove_file(old.join("loading")).unwrap();
    pending.await.unwrap();
    let old_stop = gw.audio_host_control(Speech);
    assert!(gw.managed_audio_busy());
    old_stop.stop().await.unwrap();
    assert!(!gw.managed_audio_busy());
    assert_eq!(send(&gw, TTS).send().await.unwrap().status(), 404);
    start(&gw, &ports, &new, Speech).await.unwrap();
    assert!(old_stop.stop().await.is_err());
    assert_eq!(send(&gw, TTS).send().await.unwrap().status(), 200);
    assert!(new.join("received").exists());
    assert!(!old.join("received").exists());
    assert_eq!(std::fs::read(old.join("user")).unwrap(), b"unchanged");
    gw.shutdown().await;
    assert!(ports.is_empty());
}

#[tokio::test]
async fn confirmation_after_rebind_tracks_the_published_runner() {
    for (kind, path, sibling, other) in [
        (Speech, TTS, Transcriptions, ASR),
        (Transcriptions, ASR, Speech, TTS),
    ] {
        let (gw, ports, tmp) = setup().await;
        let old = tmp.path().join("old");
        let new = tmp.path().join("new");
        start(&gw, &ports, &tmp.path().join("sibling"), sibling).await.unwrap();
        let mut launch = gw.audio_host_control(kind);
        start_control(&mut launch, &ports, &old, kind).await.unwrap();
        // Exact desktop gap: publication finished, but app.slot is still held
        // by the rebind. Confirm only after the new listener is installed.
        let before = gw.addr();
        gw.rebind("127.0.0.1:0".parse().unwrap(), Default::default()).await.unwrap();
        assert_ne!(before, gw.addr());
        let confirmed = launch.published_on(&gw);
        assert_eq!(send(&gw, path).send().await.unwrap().status(), 200);
        let bytes = std::fs::metadata(old.join("received")).unwrap().len();
        assert!(confirmed, "desktop rejected a live publication that served {bytes} bytes");
        assert_eq!(send(&gw, other).send().await.unwrap().status(), 200);

        gw.stop_audio_host(kind).await.unwrap();
        assert!(!launch.published_on(&gw));
        start(&gw, &ports, &new, kind).await.unwrap();
        assert!(!launch.published_on(&gw));
        assert!(launch.stop().await.is_err());
        assert_eq!(send(&gw, path).send().await.unwrap().status(), 200);
        assert!(new.join("received").exists());
        assert_eq!(std::fs::metadata(old.join("received")).unwrap().len(), bytes);
        assert_eq!(send(&gw, other).send().await.unwrap().status(), 200);
        gw.shutdown().await;
        assert!(ports.is_empty());
    }
}

#[tokio::test]
async fn confirmation_rebind_before_publication_cancels_the_old_launch() {
    for (kind, path) in [(Speech, TTS), (Transcriptions, ASR)] {
        let (gw, ports, tmp) = setup().await;
        let old = tmp.path().join("loading");
        std::fs::create_dir(&old).unwrap();
        std::fs::write(old.join("loading"), b"").unwrap();
        let mut launch = gw.audio_host_control(kind);
        let mut pending = Box::pin(start_control(&mut launch, &ports, &old, kind));
        tokio::select! {
            result = &mut pending => panic!("unexpected publication: {result:?}"),
            _ = until(|| old.join("started").exists()) => {}
        }
        gw.rebind("127.0.0.1:0".parse().unwrap(), Default::default()).await.unwrap();
        assert!(pending.await.unwrap_err().to_string().contains("cancelled"));
        assert!(ports.is_empty());
        assert!(!launch.published_on(&gw));
        assert_eq!(send(&gw, path).send().await.unwrap().status(), 404);
        let new = tmp.path().join("new");
        start(&gw, &ports, &new, kind).await.unwrap();
        assert!(launch.stop().await.is_err());
        assert_eq!(send(&gw, path).send().await.unwrap().status(), 200);
        assert!(new.join("received").exists());
        assert!(!old.join("received").exists());
        gw.shutdown().await;
        assert!(ports.is_empty());
    }
}

#[tokio::test]
async fn confirmation_late_stop_cannot_revoke_a_successor_after_natural_exit() {
    let (gw, ports, tmp) = setup().await;
    let old = tmp.path().join("old");
    let mut launch = gw.audio_host_control(Speech);
    start_control(&mut launch, &ports, &old, Speech).await.unwrap();
    let delayed = gw.audio_host_control(Speech);
    for flag in ["release", "crash"] {
        std::fs::write(old.join(flag), b"").unwrap();
    }
    until(|| ports.is_empty() && !gw.audio_route_configured(Speech)).await;
    let new = tmp.path().join("new");
    start(&gw, &ports, &new, Speech).await.unwrap();
    assert!(!launch.published_on(&gw));
    assert!(delayed.stop().await.is_err(), "stale stop took ownership of a successor");
    assert!(launch.stop().await.is_err());
    assert_eq!(send(&gw, TTS).send().await.unwrap().status(), 200);
    assert!(!old.join("received").exists());
    gw.shutdown().await;
    assert!(ports.is_empty());
}

#[tokio::test]
async fn closed_listener_keeps_stop_available_through_pending_cleanup() {
    for (kind, path, sibling) in [(Speech, TTS, Transcriptions), (Transcriptions, ASR, Speech)] {
        let (gw, ports, tmp) = setup().await;
        let dir = tmp.path().join("host");
        start(&gw, &ports, &dir, kind).await.unwrap();
        assert!(gw.managed_audio_owned(kind));
        assert!(!gw.managed_audio_owned(sibling));
        let addr = "127.0.0.1:0".parse().unwrap();
        gw.fail_binding_for_tests(Some(addr));
        assert!(gw.rebind(addr, Default::default()).await.is_err());
        gw.close_listener();
        assert!(!gw.is_listening());
        assert!(gw.managed_audio_owned(kind));
        assert!(gw.managed_audio_busy());

        // Drop the stop after detach, before the current-thread watcher runs.
        let stale = gw.audio_host_control(kind);
        let mut first = Box::pin(gw.stop_audio_host(kind));
        assert!(futures_util::poll!(&mut first).is_pending());
        drop(first);
        assert!(stale.stop().await.is_err());
        assert!(!gw.audio_route_configured(kind));
        assert!(gw.managed_audio_owned(kind));
        assert!(gw.managed_audio_busy());
        gw.audio_host_control(kind).stop().await.unwrap();
        assert!(!gw.managed_audio_owned(kind));
        assert!(!gw.managed_audio_busy());
        assert!(ports.is_empty());

        gw.fail_binding_for_tests(None);
        gw.rebind(addr, Default::default()).await.unwrap();
        assert_eq!(send(&gw, path).send().await.unwrap().status(), 404);
        assert!(!dir.join("received").exists());
        gw.shutdown().await;
    }
}
