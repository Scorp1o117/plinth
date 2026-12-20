//! Audio sidecars are independent of the active text engine and the instance registry.
use super::*;
use crate::contract::{ExtraArgs, RunOn, Support};
use crate::library::Library;
use crate::port::{owns_connection, PortRegistry};
use crate::runner::{InstanceRunner, LaunchRequest};
use tokio::sync::watch;

/// The engine's publication and any questions it could not answer in advance.
#[derive(Debug)]
pub struct AudioStart {
    pub view: InstanceView,
    pub warnings: Vec<String>,
}

fn check_launch(library: &Library, request: &LaunchRequest<'_>) -> Result<Vec<String>> {
    let plan = request.prepared;
    let build = request
        .engine
        .manifest()
        .resolve(library.root())
        .map_err(|e| Error::Gateway(e.message))?;
    if build.engine_id != plan.build.engine_id
        || plan.build.executable.canonicalize().ok().as_ref() != Some(&build.executable)
        || plan.build.build_dir.canonicalize().ok().as_ref() != Some(&build.build_dir)
        || !crate::runner::is_plain_generated_name(&request.engine_label)
    {
        return Err(Error::Gateway(
            "audio launch does not match its verified build or run folder".into(),
        ));
    }
    let caps = request.engine.capabilities(&plan.build, request.hw);
    let mut warnings = vec![];
    match caps.reads(plan.model.format) {
        Support::No { reason } => return Err(Error::Gateway(reason)),
        Support::Unknown { why } => warnings.push(why),
        Support::Yes => {}
    }
    match caps.can_run_on {
        RunOn::No { reason } => return Err(Error::Gateway(reason)),
        RunOn::Unknown { why } => warnings.push(why),
        RunOn::Yes => {}
    }
    if let ExtraArgs::Refused { why } = caps.extra_args {
        if !plan.options.extra_args.is_empty() {
            return Err(Error::Gateway(why));
        }
    }
    Ok(warnings)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioKind {
    Transcriptions,
    Speech,
}

impl AudioKind {
    fn for_path(path: &str) -> Self {
        match path {
            "/v1/audio/transcriptions" => Self::Transcriptions,
            "/v1/audio/speech" => Self::Speech,
            _ => unreachable!("only audio routes enter this handler"),
        }
    }
}

pub(super) struct Route {
    port: u16,
    target: Target,
}

enum Target {
    Managed(Arc<InstanceRunner>),
    External(u32),
}

#[derive(Default)]
pub(super) struct AudioHosts([Option<Arc<Route>>; 2]);

impl AudioHosts {
    // None keeps the original unconfigured gateway behavior. When either host
    // is attached, a missing sibling must not fall through to the text engine.
    pub(super) fn route(&self, path: &str) -> Option<Option<Arc<Route>>> {
        self.0
            .iter()
            .any(Option::is_some)
            .then(|| self.0[AudioKind::for_path(path) as usize].clone())
    }

    fn detach(&mut self, kind: AudioKind, runner: &Arc<InstanceRunner>) {
        let slot = &mut self.0[kind as usize];
        if slot
            .as_ref()
            .and_then(|r| r.runner())
            .is_some_and(|r| Arc::ptr_eq(r, runner))
        {
            *slot = None;
        }
    }
}

// Each explicit launch has a fresh runner. A delayed exit cannot own a successor,
// even when the kernel reuses the same port. Request snapshots never own teardown.
struct Owner {
    state: Arc<GwState>,
    kind: AudioKind,
    runner: Arc<InstanceRunner>,
}

fn cleanup_pending(runner: &InstanceRunner) -> bool {
    // The watcher clears pid before releasing the reservation and locks.
    runner
        .cleanup()
        .is_some_and(|rx| *rx.borrow() != crate::runner::CleanupPhase::Done)
}

impl Owner {
    fn pending(&self) -> bool {
        cleanup_pending(&self.runner)
    }

    fn revoke(&self) {
        self.state
            .audio
            .write()
            .unwrap()
            .detach(self.kind, &self.runner);
        // The audio contract has no graceful stop request. Never send a shutdown
        // command to a port that might now belong to a different process.
        self.runner.kill_tree();
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        self.revoke();
    }
}

// Dropping the start future must kill the child, but leave its cleanup in the slot.
struct Starting<'a>(Option<&'a Owner>);

impl Drop for Starting<'_> {
    fn drop(&mut self) {
        if let Some(owner) = self.0 {
            owner.revoke();
        }
    }
}

type AudioOwner = tokio::sync::Mutex<Option<Owner>>;
type RunnerId = std::sync::Weak<InstanceRunner>;

// Each launch creates a fresh runner. Serialize registering that identity
// with issuing a stop, without ever waiting for readiness under this lock.
struct Launches {
    current: Mutex<RunnerId>,
    cancel: watch::Sender<()>,
}

pub(super) struct Slot {
    owner: Arc<AudioOwner>,
    launches: Arc<Launches>,
}

/// A single kind and cancellation generation. Keeping a handle cannot keep a
/// gateway's sender or its managed child alive after the gateway is dropped.
pub struct AudioHostControl {
    kind: AudioKind,
    state: Arc<GwState>,
    owner: std::sync::Weak<AudioOwner>,
    signal: std::sync::Weak<Launches>,
    observed: RunnerId,
    cancel: watch::Receiver<()>,
    started: RunnerId,
}

impl Default for Slot {
    fn default() -> Self {
        Self {
            owner: Default::default(),
            launches: Arc::new(Launches {
                current: Mutex::default(),
                cancel: watch::channel(()).0,
            }),
        }
    }
}

impl Slot {
    pub(super) fn invalidate(&self) {
        self.launches.cancel.send_replace(());
    }

    pub(super) async fn stop(&self) -> Result<()> {
        self.invalidate();
        Self::stop_owner(&self.owner, None).await
    }

    async fn stop_owner(owner: &AudioOwner, expected: Option<&RunnerId>) -> Result<()> {
        let mut slot = owner.lock().await;
        if let Some(owner) = slot.as_ref() {
            // The previous watcher may have finished while this stop queued.
            if expected.is_some_and(|id| !id.ptr_eq(&Arc::downgrade(&owner.runner))) {
                return Err(cancelled());
            }
            owner.revoke();
            wait_stopped(&owner.runner).await?;
            *slot = None;
        }
        Ok(())
    }
}

async fn wait_stopped(runner: &InstanceRunner) -> Result<()> {
    if !runner.wait_tree_down(Duration::from_secs(30)).await {
        return Err(Error::Gateway(format!(
            "{} cleanup has not completed",
            runner.alias()
        )));
    }
    Ok(())
}

impl Gateway {
    /// A managed child can outlive the listener and even its route during
    /// cleanup. Never wait on the launch/stop mutex just to display Stop.
    pub fn managed_audio_owned(&self, kind: AudioKind) -> bool {
        let slot = &self.audio_slots[kind as usize];
        let runner = slot.launches.current.lock().unwrap().upgrade();
        runner.as_deref().is_some_and(cleanup_pending)
    }

    /// A library switch must not transfer a managed child (or its pending
    /// cleanup) with the gateway. External listeners do not own library files.
    pub fn managed_audio_busy(&self) -> bool {
        self.audio_slots.iter().any(|slot| match slot.owner.try_lock() {
            Ok(owner) => owner.as_ref().is_some_and(Owner::pending),
            Err(_) => true,
        })
    }

    /// Capture the operation before asynchronous preparation, without borrowing
    /// the desktop's gateway slot for the lifetime of a launch or shutdown.
    pub fn audio_host_control(&self, kind: AudioKind) -> AudioHostControl {
        let slot = &self.audio_slots[kind as usize];
        AudioHostControl {
            kind,
            state: self.state.clone(),
            owner: Arc::downgrade(&slot.owner),
            signal: Arc::downgrade(&slot.launches),
            observed: slot.launches.current.lock().unwrap().clone(),
            cancel: slot.launches.cancel.subscribe(),
            started: Default::default(),
        }
    }

    /// Launch the caller's prepared audio engine, including its explicit settings,
    /// model locks and readiness limits. No discovery, default model or automatic restart.
    /// The gateway owns the process until stop, exit or gateway shutdown.
    pub async fn start_audio_host(
        &self,
        kind: AudioKind,
        library: Library,
        ports: Arc<PortRegistry>,
        request: LaunchRequest<'_>,
    ) -> Result<AudioStart> {
        self.audio_host_control(kind)
            .start(library, ports, request)
            .await
    }
}

fn cancelled() -> Error {
    Error::Gateway("audio host start cancelled".into())
}

impl AudioHostControl {
    /// Compare ownership, even if a replacement gateway reused the address.
    pub fn belongs_to(&self, gw: &Gateway) -> bool {
        Arc::ptr_eq(&self.state, &gw.state)
    }

    /// Rebinding cancels preparations, but does not undo a committed route.
    /// Confirm that exact runner generation. Listener availability is reported
    /// separately so closing a listener never makes an owned child disappear.
    pub fn published_on(&self, gw: &Gateway) -> bool {
        if !self.belongs_to(gw) {
            return false;
        }
        let routes = self.state.audio.read().unwrap();
        routes.0[self.kind as usize]
            .as_ref()
            .and_then(|route| route.runner())
            .is_some_and(|runner| {
                self.started.ptr_eq(&Arc::downgrade(runner)) && runner.is_published()
            })
    }

    /// Signal only the observed launch, then recheck after taking the owner lock.
    pub async fn stop(&self) -> Result<()> {
        let owner = self.owner.upgrade().ok_or_else(cancelled)?;
        {
            let launches = self.signal.upgrade().ok_or_else(cancelled)?;
            let current = launches.current.lock().unwrap();
            if !self.observed.ptr_eq(&current) || self.cancel.has_changed().unwrap_or(true) {
                return Err(cancelled());
            }
            launches.cancel.send_replace(());
        }
        Slot::stop_owner(&owner, Some(&self.observed)).await
    }

    pub async fn start(
        &mut self,
        library: Library,
        ports: Arc<PortRegistry>,
        request: LaunchRequest<'_>,
    ) -> Result<AudioStart> {
        let kind = self.kind;
        if request.restart.mode != crate::instances::RestartMode::No {
            return Err(Error::Gateway(
                "audio hosts require explicit restarts".into(),
            ));
        }
        let index = kind as usize;
        let slot = self.owner.upgrade().ok_or_else(cancelled)?;
        let mut cancel = self.cancel.clone();
        let mut current = slot
            .try_lock()
            .map_err(|_| Error::Gateway("audio host operation in progress".into()))?;
        if cancel.has_changed().unwrap_or(true) {
            return Err(cancelled());
        }
        if current.as_ref().is_some_and(Owner::pending) {
            return Err(Error::Gateway("stop the current audio host first".into()));
        }
        *current = None;
        if self.state.audio.read().unwrap().0[index].is_some() {
            return Err(Error::Gateway(
                "detach the external audio host first".into(),
            ));
        }
        let alias = match kind {
            AudioKind::Transcriptions => "audio-transcriptions",
            AudioKind::Speech => "audio-speech",
        };
        let warnings = check_launch(&library, &request)?;
        let runner = Arc::new(
            InstanceRunner::new(alias, library, ports)
                .map_err(|e| Error::Gateway(e.detail().to_owned()))?,
        );
        {
            let launches = self.signal.upgrade().ok_or_else(cancelled)?;
            let mut id = launches.current.lock().unwrap();
            if cancel.has_changed().unwrap_or(true) || !self.observed.ptr_eq(&id) {
                return Err(cancelled());
            }
            self.observed = Arc::downgrade(&runner);
            *id = self.observed.clone();
        }
        let owner = current.insert(Owner {
            kind,
            runner: runner.clone(),
            state: self.state.clone(),
        });
        let mut starting = Starting(Some(owner));
        let outcome = tokio::select! {
            biased;
            _ = cancel.changed() => {
                drop(starting);
                wait_stopped(&runner).await?;
                return Err(cancelled());
            }
            result = runner.start(request) => result,
        };
        if let Some(error) = outcome.error {
            return Err(Error::Gateway(error.detail().to_owned()));
        }
        let view = runner.view();
        let port = view
            .port
            .filter(|&p| {
                outcome.published && view.is_published() && p != self.state.listen.read().unwrap().port()
            })
            .ok_or_else(|| Error::Gateway("audio host exited before publication".into()))?;
        {
            let mut hosts = self.state.audio.write().unwrap();
            // Serialize the final check and route commit with stop's send_replace.
            // Cancellation can arrive during the last poll of runner.start.
            let _live = self.signal.upgrade().ok_or_else(cancelled)?;
            let signal = cancel.borrow();
            if signal.has_changed() {
                return Err(cancelled());
            }
            hosts.0[index] = Some(Arc::new(Route {
                port,
                target: Target::Managed(runner.clone()),
            }));
            starting.0 = None;
        }
        self.started = Arc::downgrade(&runner);
        let state = Arc::downgrade(&self.state);
        tokio::spawn(async move {
            // The cleanup watch retains completion even if exit beat this task.
            if let Some(mut cleanup) = runner.cleanup() {
                let _ = cleanup
                    .wait_for(|p| *p == crate::runner::CleanupPhase::Done)
                    .await;
            }
            if let Some(state) = state.upgrade() {
                state.audio.write().unwrap().detach(kind, &runner);
            }
        });
        Ok(AudioStart { view, warnings })
    }
}

impl Gateway {
    /// Revoke one managed route before terminating its own process tree.
    pub async fn stop_audio_host(&self, kind: AudioKind) -> Result<()> {
        self.audio_host_control(kind).stop().await
    }

    /// Attach trusted, externally supervised hosts. The caller must detach before
    /// releasing their ports. Pin each existing listener's PID at attachment. This
    /// legacy API cannot replace a managed launch or attest the caller's choice.
    pub fn set_audio_hosts(&self, transcriptions: Option<u16>, speech: Option<u16>) -> Result<()> {
        let listen = self.addr().port();
        let ports = [transcriptions, speech];
        if ports.into_iter().flatten().any(|p| p == 0 || p == listen) {
            return Err(Error::Gateway(
                "audio requires a nonzero port distinct from the gateway".into(),
            ));
        }
        let busy = |_| Error::Gateway("stop managed audio hosts first".into());
        let a = self.audio_slots[0].owner.try_lock().map_err(busy)?;
        let b = self.audio_slots[1].owner.try_lock().map_err(busy)?;
        if a.as_ref().is_some_and(Owner::pending) || b.as_ref().is_some_and(Owner::pending) {
            return Err(Error::Gateway("stop managed audio hosts first".into()));
        }
        let mut routes = AudioHosts::default();
        for (slot, port) in routes.0.iter_mut().zip(ports) {
            if let Some(port) = port {
                let proof = crate::port::prove_port_ownership(port, &[std::process::id()]);
                let pid = proof.owner_pid().ok_or_else(|| {
                    Error::Gateway(format!(
                        "cannot identify the audio listener on port {port}: {}",
                        proof.describe(port, &[std::process::id()])
                    ))
                })?;
                *slot = Some(Arc::new(Route {
                    port,
                    target: Target::External(pid),
                }));
            }
        }
        let mut hosts = self.state.audio.write().unwrap();
        if hosts.0.iter().flatten().any(|r| r.runner().is_some()) {
            return Err(Error::Gateway("stop managed audio hosts first".into()));
        }
        *hosts = routes;
        Ok(())
    }
}

impl Route {
    fn runner(&self) -> Option<&Arc<InstanceRunner>> {
        match &self.target {
            Target::Managed(runner) => Some(runner),
            Target::External(_) => None,
        }
    }

    fn current(&self, state: &GwState, path: &str) -> bool {
        let slot = AudioKind::for_path(path) as usize;
        state.audio.read().unwrap().0[slot]
            .as_deref()
            .is_some_and(|r| std::ptr::eq(r, self))
            && self.port != state.listen.read().unwrap().port()
            && self.runner().is_none_or(|runner| runner.is_published())
    }

    async fn connect(&self) -> Option<tokio::net::TcpStream> {
        let stream = tokio::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, self.port))
            .await
            .ok()?;
        let port = self.port;
        let peer = stream.local_addr().ok()?.port();
        // The kernel may complete the handshake before the server accepts.
        // Wait briefly for the accepted socket, without writing even headers.
        for _ in 0..20 {
            let pids = match &self.target {
                Target::Managed(runner) => {
                    let view = runner.view();
                    if !view.is_published() || view.port != Some(port) {
                        return None;
                    }
                    view.pids
                }
                Target::External(pid) => vec![*pid],
            };
            if tokio::task::spawn_blocking(move || owns_connection(port, peer, &pids))
                .await
                .ok()?
            {
                return Some(stream);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        None
    }
}

struct Connection(tokio::task::JoinHandle<()>);

impl Drop for Connection {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub(super) async fn forward(
    route: Option<Arc<Route>>,
    mut g: LogGuard,
    path: &str,
    headers: &HeaderMap,
    body: Body,
    max_body: usize,
) -> Response {
    let Some(route) = route else {
        return unavailable(
            503,
            "no local audio host is configured for this route",
            &mut g,
        );
    };
    g.entry.backend_port = Some(route.port);
    g.start_recording(Inference::Audio, 0, None);
    let bytes = match axum::body::to_bytes(body, max_body).await {
        Ok(b) => b,
        Err(_) => {
            return openai_error(
                413,
                Coded::new(Code::RequestTooLarge),
                "the request is too large",
                "request_too_large",
                &mut g,
            )
        }
    };
    if !route.current(&g.st, path) {
        return unavailable(503, "the local audio host changed during upload", &mut g);
    }
    let Ok(Some(socket)) = tokio::time::timeout(Duration::from_secs(5), route.connect()).await
    else {
        return unavailable(502, "could not connect to the local audio host", &mut g);
    };
    // One HTTP/1 exchange on the verified socket. No proxy, reconnect, redirect,
    // query string or client credentials. The engine interprets the body verbatim.
    let Ok((mut sender, connection)) =
        hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(socket)).await
    else {
        return unavailable(502, "audio host handshake failed", &mut g);
    };
    let driver = Connection(tokio::spawn(async move {
        let _ = connection.await;
    }));
    let mut request = Request::post(path)
        .header(header::HOST, format!("127.0.0.1:{}", route.port))
        .header(header::CONNECTION, "close");
    if let Some(ct) = headers.get(header::CONTENT_TYPE) {
        request = request.header(header::CONTENT_TYPE, ct);
    }
    if !route.current(&g.st, path) {
        return unavailable(503, "the local audio host changed during upload", &mut g);
    }
    let up = match sender
        .send_request(request.body(Body::from(bytes)).unwrap())
        .await
    {
        Ok(up) if !up.status().is_redirection() && !up.status().is_informational() => up,
        _ => {
            return unavailable(
                502,
                "the local audio host did not answer or returned a redirect",
                &mut g,
            )
        }
    };
    let status = up.status();
    let ct = up
        .headers()
        .get(header::CONTENT_TYPE)
        .cloned()
        .unwrap_or_else(|| HeaderValue::from_static("application/octet-stream"));
    let retry = up.headers().get(header::RETRY_AFTER).cloned();
    let stream = Body::new(up.into_body()).into_data_stream().map(move |r| {
        let _keep_alive = &driver;
        r.map_err(std::io::Error::other)
    });
    let mut response = stream_response(status, ct, Box::pin(stream), g);
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if let Some(value) = retry {
        response.headers_mut().insert(header::RETRY_AFTER, value);
    }
    response
}

fn unavailable(status: u16, detail: &str, g: &mut LogGuard) -> Response {
    openai_error(
        status,
        Coded::new(Code::EngineUnavailable).with("detail", detail),
        detail,
        "engine_unavailable",
        g,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::autoload::{AutoLoadAnswer, AutoLoadAsk};
    use crate::manage::{BoxFut, LibraryModel, LoadOutcome, LoadRequest};
    use std::result::Result;

    #[tokio::test]
    async fn a_missing_audio_kind_never_falls_through_to_text_and_stays_unavailable() {
        use axum::body::Body;
        use axum::extract::{ConnectInfo, State};
        use axum::http::{header, Request};
        use std::time::Duration;

        let gw = Gateway::start(GatewayConfig {
            listen: "127.0.0.1:0".parse().unwrap(),
            ..Default::default()
        })
        .await
        .unwrap();
        let asr = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let asr_port = asr.local_addr().unwrap().port();
        let text = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let text_port = text.local_addr().unwrap().port();
        gw.set_backend(Some(ActiveBackend {
            port: text_port,
            alias: "text".into(),
            native_messages: false,
            engine: None,
        }));
        gw.set_audio_hosts(Some(asr_port), None).unwrap();
        let status = gw.audio_status();
        assert!(status.transcriptions.configured && status.transcriptions.ready);
        assert!(!status.speech.configured && !status.speech.ready);

        let request = Request::post("/v1/audio/speech")
            .header(header::HOST, "127.0.0.1")
            .body(Body::from(r#"{"input":"hello","response_format":"wav"}"#))
            .unwrap();
        let resp = handle(State(gw.state.clone()), ConnectInfo(gw.addr()), request).await;
        assert_eq!(resp.status(), 503);
        let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024).await.unwrap();
        let text_body = String::from_utf8_lossy(&bytes);
        assert!(text_body.contains("no local audio host is configured for this route"), "{text_body}");
        assert!(
            tokio::time::timeout(Duration::from_millis(100), text.accept()).await.is_err(),
            "the text backend must receive no connection for a missing audio route"
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(100), asr.accept()).await.is_err(),
            "a missing sibling audio route must not connect to the other audio host"
        );
        gw.shutdown().await;
    }

    #[tokio::test]
    async fn external_attachment_cannot_replace_a_managed_route() {
        let gw = Gateway::start(GatewayConfig {
            listen: "127.0.0.1:0".parse().unwrap(),
            ..Default::default()
        })
        .await
        .unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let ports = Arc::new(PortRegistry::new());
        let runner = Arc::new(
            InstanceRunner::new("audio-transcriptions", Library::new(tmp.path()), ports).unwrap(),
        );
        {
            let mut slot = gw.audio_slots[0].owner.lock().await;
            *slot = Some(Owner {
                state: gw.state.clone(),
                kind: AudioKind::Transcriptions,
                runner: runner.clone(),
            });
        }
        gw.state.audio.write().unwrap().0[0] = Some(Arc::new(Route {
            port: 12345,
            target: Target::Managed(runner),
        }));
        assert!(gw.audio_route_configured(AudioKind::Transcriptions));

        // Legacy external attachment must not clear or replace an existing managed route.
        assert!(gw.set_audio_hosts(None, None).is_err());
        let kept = gw.audio_status();
        assert!(kept.transcriptions.configured && kept.transcriptions.ready);
        assert!(!kept.speech.configured && !kept.speech.ready);
        assert!(gw.audio_route_configured(AudioKind::Transcriptions));

        gw.state.audio.write().unwrap().0[0] = None;
        *gw.audio_slots[0].owner.lock().await = None;
        gw.shutdown().await;
    }

    #[tokio::test]
    async fn failed_audio_attachment_preserves_the_existing_route() {
        let gw = Gateway::start(GatewayConfig {
            listen: "127.0.0.1:0".parse().unwrap(),
            ..Default::default()
        })
        .await
        .unwrap();
        let asr = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let asr_port = asr.local_addr().unwrap().port();
        gw.set_audio_hosts(Some(asr_port), None).unwrap();
        assert!(gw.audio_route_configured(AudioKind::Transcriptions));
        assert!(!gw.audio_route_configured(AudioKind::Speech));

        // Rejecting an invalid replacement must not disturb the already attached route.
        assert!(gw.set_audio_hosts(None, Some(0)).is_err());
        let kept = gw.audio_status();
        assert!(kept.transcriptions.configured && kept.transcriptions.ready);
        assert!(!kept.speech.configured && !kept.speech.ready);
        assert!(gw.audio_route_configured(AudioKind::Transcriptions));

        gw.set_audio_hosts(None, None).unwrap();
        let cleared = gw.audio_status();
        assert!(!cleared.transcriptions.configured && !cleared.transcriptions.ready);
        gw.shutdown().await;
    }

    #[test]
    fn late_exit_cannot_detach_a_successor_on_the_same_port() {
        let tmp = tempfile::tempdir().unwrap();
        let ports = Arc::new(PortRegistry::new());
        let launch = || {
            Arc::new(
                InstanceRunner::new("audio-speech", Library::new(tmp.path()), ports.clone())
                    .unwrap(),
            )
        };
        let old = launch();
        let new = launch();
        let mut hosts = AudioHosts::default();
        let route = |runner| {
            Some(Arc::new(Route {
                port: 12345,
                target: Target::Managed(runner),
            }))
        };
        hosts.0[1] = route(old.clone());
        hosts.0[1] = route(new.clone());
        hosts.detach(AudioKind::Speech, &old);
        assert!(hosts.0[1].is_some());
        hosts.detach(AudioKind::Speech, &new);
        assert!(hosts.0[1].is_none());
    }

    #[derive(Default)]
    struct SwitchChecks(Mutex<Vec<u64>>);

    impl Management for SwitchChecks {
        fn auto_load(&self, ask: AutoLoadAsk) -> BoxFut<'_, AutoLoadAnswer> {
            self.0.lock().unwrap().push(ask.others_in_flight);
            Box::pin(async { AutoLoadAnswer::NotApplicable })
        }

        fn list_models(&self) -> BoxFut<'_, Result<Vec<LibraryModel>, ManageError>> {
            unreachable!()
        }
        fn load(&self, _: LoadRequest) -> BoxFut<'_, Result<LoadOutcome, ManageError>> {
            unreachable!()
        }
        fn stop(&self) -> BoxFut<'_, Result<(), ManageError>> {
            unreachable!()
        }
        fn load_state(&self) -> Value {
            unreachable!()
        }
    }

    #[tokio::test]
    async fn audio_upload_counts_for_metrics_but_not_for_text_switches() {
        let gw = Gateway::start(GatewayConfig {
            listen: "127.0.0.1:0".parse().unwrap(),
            ..Default::default()
        })
        .await
        .unwrap();
        let checks = Arc::new(SwitchChecks::default());
        gw.set_management(Some(checks.clone()));
        let metrics = MetricsService::start(metrics::MetricsConfig {
            gpu: metrics::GpuMode::Off,
            probe_engine: false,
            ..Default::default()
        })
        .unwrap();
        gw.set_metrics(Some(metrics.clone()));
        let host = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = host.local_addr().unwrap().port();
        gw.set_audio_hosts(Some(port), Some(port)).unwrap();

        let post = |path: &str, body| {
            let req = Request::post(path)
                .header(header::HOST, "127.0.0.1")
                .body(body)
                .unwrap();
            handle(State(gw.state.clone()), ConnectInfo(gw.addr()), req)
        };
        let pending =
            || Body::from_stream(futures_util::stream::pending::<std::io::Result<Bytes>>());
        let chat = "/v1/chat/completions";
        let switch = || post(chat, Body::from(r#"{"model":"other"}"#));

        // Poll up to the body read. Dropping a pending request simulates a cancelled upload.
        let last_text = || gw.state.activity.lock().unwrap().last_text;
        let before_upload = last_text();
        let mut audio = Box::pin(post("/v1/audio/speech", pending()));
        assert!(futures_util::poll!(&mut audio).is_pending());
        assert_eq!(gw.activity().in_flight, 1);
        assert_eq!(metrics.live_requests().len(), 1);
        assert_eq!(gw.text_activity().in_flight, 0);
        assert_eq!(last_text(), before_upload);
        switch().await;
        let mut text = Box::pin(post(chat, pending()));
        assert!(futures_util::poll!(&mut text).is_pending());
        assert_eq!(gw.activity().in_flight, 2);
        switch().await;
        drop(text);
        switch().await;
        let after_switch = last_text();
        drop(audio);
        assert_eq!(last_text(), after_switch);
        assert_eq!(gw.activity().in_flight, 0);
        assert!(metrics.live_requests().is_empty());
        assert_eq!(
            metrics.recent_requests(1)[0].result,
            RequestResult::Cancelled
        );
        assert_eq!(*checks.0.lock().unwrap(), [0, 1, 0]);

        // An upload error also runs the guard, without resetting the idle timer.
        let broken = Body::from_stream(futures_util::stream::once(async {
            Err::<Bytes, _>(std::io::Error::other("broken upload"))
        }));
        assert_eq!(post("/v1/audio/transcriptions", broken).await.status(), 413);
        assert_eq!(last_text(), after_switch);
        assert_eq!(gw.activity().in_flight, 0);
        assert_eq!(gw.text_activity().in_flight, 0);
        assert!(metrics.live_requests().is_empty());
        assert_eq!(metrics.recent_requests(1)[0].result, RequestResult::Error);
        metrics.shutdown();
        gw.shutdown().await;
    }
}
