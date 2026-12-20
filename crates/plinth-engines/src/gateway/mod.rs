//! The unified local API: one fixed address in front of whichever engine is running.
//!
//! * `/v1/models`, `/v1/chat/completions`, `/v1/completions`, `/v1/embeddings`, and `/v1/responses`
//!   are proxied with streaming bodies (SSE passes through chunk by chunk, nothing is buffered).
//!   `/v1/responses` is native pass-through only: no protocol translation and no silent fallback.
//! * `POST /v1/rerank` passes through to an already running backend without switching models.
//! * `/v1/messages` (Anthropic) is passed through when the engine has it and translated to chat
//!   completions otherwise ([`anthropic`]).
//! * [`Gateway::set_audio_hosts`] opts into local transcription and speech without switching the text engine.
//! * Switching the engine changes [`Gateway::set_backend`]; the client address never changes.
//! * By default only loopback addresses can be bound, requests with a foreign `Host` or a non-local
//!   `Origin` are refused (DNS rebinding and drive-by browser pages).
//! * The management API (`/plinth/v1/...`) takes browser requests only from the app's own origin (`tauri.localhost`), not
//!   from other localhost ports, and every request that changes something needs a proof that the caller knows the Windows user's
//!   local management token (header `x-plinth-local-proof`, answered from a challenge, see [`plinth_runtime::local_peer`]; the
//!   token itself is never sent) also from this PC. Reading status stays open on loopback.
//! * **LAN mode** is an opt-in ([`SecurityConfig`], see [`security`]): the gateway listens on `0.0.0.0` and accepts
//!   private LAN addresses. Without keys (the 0.1.7 default) they are admitted with no key at all; with keys the 0.1.6
//!   rules apply and the management API stays loopback-only unless separately enabled with its own key. Public source
//!   addresses are refused even when bound wide.
//! * `/admin` is the same-origin management page served by the gateway itself ([`admin`]). Since 0.1.8 it signs in with the
//!   management key and gets a server-side session (an `HttpOnly` cookie and a CSRF token, see [`session`]); the key is never
//!   stored in the browser. Every request that changes something from a browser also passes the `Origin`/`Host` check below,
//!   and one made with the session carries its CSRF token. Everything that changed through the management API is in the
//!   audit log ([`session::Audit`]), served at `/plinth/v1/admin/audit`.
//! * One JSONL access log line per request (client address, remote or local, how it was admitted),
//!   without prompt or answer text, and one [`RequestRecord`](crate::metrics::RequestRecord) per
//!   inference request for the performance monitor.

pub mod admin;
pub mod admin_settings;
mod audio;
mod audio_status;
pub use audio::{AudioHostControl, AudioKind, AudioStart};
pub use audio_status::{AudioRouteStatus, AudioStatus};
mod chat;
pub mod anthropic;
pub mod security;
pub mod session;

use std::collections::{HashMap, VecDeque};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::task::{Context, Poll};
use std::time::{Duration, Instant, SystemTime};

use axum::body::Body;
use axum::extract::{ConnectInfo, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, Request, StatusCode};
use axum::response::Response;
use axum::Router;
use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use plinth_core::msg::{Code, Coded};
use plinth_runtime::local_token::LocalToken;
use serde::Serialize;
use serde_json::{json, Value};

pub use security::SecurityConfig;
use security::{Decision, FailureLimiter, RouteClass};

use crate::error::{Error, Result};
use crate::instances::registry::{
    IdResolution, InstanceRegistry, QueuePermit, QueueRefusal, RegistryInstance, RouteKind, RouteOutcome, RoutingMap,
};
use crate::instances::{AutoLoad, Instance, InstanceLauncher};
use crate::library::utc_iso;
use crate::manage::{Management, ManageError};
use crate::runner::{InstanceView, RunnerEvent, RunnerState};
use crate::metrics::usage::{self, UsageTap};
use crate::metrics::{self, InFlight, MetricsService, RequestRecord, RequestResult};
use crate::thinking;
use crate::types::EngineId;

pub const DEFAULT_ADDR: &str = "127.0.0.1:17870";
/// The instance the 0.1.7 routes drive (section 6.4): `/plinth/v1/models/load` and
/// `/plinth/v1/stop` mean the migrated instance, and nothing else.
const DEFAULT_ALIAS: &str = "default";
/// Largest body of a management request (a model name and a few settings).
const MAX_MANAGEMENT_BODY: usize = 64 << 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessagesMode {
    /// Pass `/v1/messages` through when the engine supports it, else translate.
    Auto,
    /// Always translate to chat completions (used to test the translation on a native engine).
    Translate,
}

/// The gateway-side auto-load values (`docs/instances-v1.md` sections 5.3 and 6.2): who may start an
/// instance from a request, and how long one request waits for it.
///
/// The values live in the data folder's `settings.json` under `gateway`, and are resolved as the
/// new key, else the library's `autoload.json`, else the 0.1.7 default — [`crate::instances::attach`]
/// does that resolution and hands the answer to [`Gateway::set_auto_load`]. A gateway built without
/// one has exactly 0.1.7's behaviour: no remote start (`allow_remote` false), and a request waits
/// 120 seconds (`timeout_secs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GatewayAutoLoad {
    /// A request from another device may start an instance. Both this and the instance's own
    /// `auto_load: allow` must agree, as `remote_allowed` does in 0.1.7's auto-load.
    pub remote: bool,
    /// How long a request waits for the instance it started to become ready, in seconds.
    pub wait_secs: u64,
}

impl Default for GatewayAutoLoad {
    fn default() -> Self {
        Self { remote: false, wait_secs: crate::autoload::AutoLoadConfig::default().timeout_secs }
    }
}

#[derive(Clone)]
pub struct GatewayConfig {
    pub listen: SocketAddr,
    pub access_log: Option<PathBuf>,
    pub messages_mode: MessagesMode,
    /// Remote access settings. The default is "off": loopback only, no key.
    pub security: SecurityConfig,
    /// The Windows user's own secret that state-changing management routes need, from this PC too (see
    /// [`plinth_runtime::local_token`]). Without one those routes answer 503 and nothing can change through the API.
    pub local_token: Option<LocalToken>,
    /// What an inference request gets when it says nothing about reasoning: `true` (the Settings switch "API requests
    /// ask for no thinking") writes the engine's own "no thinking" field; `false` (the default) leaves the decision to
    /// the request, so only a client that asks for it gets no reasoning. See [`crate::thinking`].
    pub api_thinking_off: bool,
    /// What the `/admin` page may read and change about the program that hosts the gateway (the desktop app attaches
    /// one; the CLI leaves it out and the page then shows "not available here"). See [`AdminActions`].
    pub admin: Option<Arc<dyn AdminActions>>,
    /// How long an `/admin` session lasts without use and at most. Tests make both short.
    pub session_timings: Option<(Duration, Duration)>,
}

/// What the `/admin` page can ask the program that hosts the gateway. Only the desktop implements it; without one the
/// page still shows the gateway's own status, models and LAN state read-only.
pub trait AdminActions: Send + Sync {
    /// Effective launch context for the running engine, if known.
    fn chat_context(&self, _alias: &str) -> Option<u32> {
        None
    }

    /// The library path, engines, proxy and version, without secrets. `Value::Null` means "not available here".
    fn program_settings(&self) -> Value {
        Value::Null
    }
    /// Turns the LAN mode on or off (persisting it and moving the listener) and answers what is live now.
    fn set_lan<'a>(&'a self, enabled: bool, require_key: bool) -> AdminFut<'a, std::result::Result<Value, String>>;

    /// The editable settings, as the program's own view: library, engines, proxy, sources, LAN, updates, secrets
    /// masked. `Value::Null` when this program has none to offer (the page then shows them read-only).
    fn settings(&self) -> Value {
        Value::Null
    }

    /// Applies a patch that [`admin_settings::validate_patch`] has already accepted, persists it and answers the new
    /// settings view (the same shape as [`settings`](Self::settings)). The program validates again with its own rules;
    /// `Err` is the sentence for the page, which never contains a secret.
    fn set_settings<'a>(&'a self, _patch: Value) -> AdminFut<'a, std::result::Result<Value, String>> {
        Box::pin(async { Err("changing the settings from the admin page is not available in this program".to_string()) })
    }

    /// The engines and their builds, with what the update check last found. `Value::Null` when there is none.
    fn engines(&self) -> Value {
        Value::Null
    }

    /// `check`, `update` or `rollback` for one engine, started in the background. `Err` is the sentence for the page.
    fn engine_action<'a>(&'a self, _id: &'a str, _action: &'a str, _confirm: bool) -> AdminFut<'a, std::result::Result<Value, String>> {
        Box::pin(async { Err("engine updates cannot be started from the admin page in this program".to_string()) })
    }
}

pub type AdminFut<'a, T> = Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

impl std::fmt::Debug for GatewayConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The admin hook has no useful debug form and may hold app state; the rest is what a test or a log reads.
        f.debug_struct("GatewayConfig")
            .field("listen", &self.listen)
            .field("access_log", &self.access_log)
            .field("messages_mode", &self.messages_mode)
            .field("security", &self.security)
            .field("local_token", &self.local_token.as_ref().map(|_| "<hidden>"))
            .field("api_thinking_off", &self.api_thinking_off)
            .field("admin", &self.admin.as_ref().map(|_| "<attached>"))
            .field("session_timings", &self.session_timings)
            .finish()
    }
}

impl Default for GatewayConfig {
    fn default() -> Self {
        Self { listen: DEFAULT_ADDR.parse().unwrap(), access_log: None, messages_mode: MessagesMode::Auto, security: SecurityConfig::default(), local_token: None, api_thinking_off: false, admin: None, session_timings: None }
    }
}

impl GatewayConfig {
    /// Listen address and security from the user's settings: `remote.listen` with the port
    /// `gateway_port`. Fails when remote mode is on without a key.
    pub fn from_settings(s: &plinth_runtime::Settings) -> Result<Self> {
        let ip = s.remote.listen_ip().map_err(|e| Error::Gateway(e.to_string()))?;
        let security = SecurityConfig::from_settings(s)?;
        Ok(Self { listen: SocketAddr::new(ip, s.gateway_port), security, api_thinking_off: s.api.thinking_off_by_default, ..Self::default() })
    }
}

/// Binds the gateway's port. With `exclusive` (every address but loopback) the port is held with
/// `SO_EXCLUSIVEADDRUSE` on Windows: without it another program could bind `127.0.0.1:<port>` next to
/// our `0.0.0.0:<port>` and take the traffic of this PC (Windows prefers the more specific address),
/// including requests that carry the access key. A second bind of the same port then fails instead.
fn bind_listener(addr: SocketAddr, exclusive: bool) -> std::io::Result<tokio::net::TcpListener> {
    let sock = if addr.is_ipv4() { tokio::net::TcpSocket::new_v4()? } else { tokio::net::TcpSocket::new_v6()? };
    #[cfg(unix)]
    sock.set_reuseaddr(true)?;
    #[cfg(windows)]
    if exclusive {
        use std::os::windows::io::AsRawSocket;
        use windows_sys::Win32::Networking::WinSock::{setsockopt, SOCKET, SOL_SOCKET, SO_EXCLUSIVEADDRUSE};
        let on: i32 = 1;
        // SAFETY: a valid socket handle and a pointer to a 4-byte option value that outlives the call.
        let r = unsafe { setsockopt(sock.as_raw_socket() as SOCKET, SOL_SOCKET, SO_EXCLUSIVEADDRUSE, (&on as *const i32).cast(), 4) };
        if r != 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    #[cfg(not(windows))]
    let _ = exclusive;
    sock.bind(addr)?;
    sock.listen(1024)
}

/// The engine instance requests are forwarded to.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ActiveBackend {
    pub port: u16,
    pub alias: String,
    /// The engine answers `/v1/messages` itself.
    pub native_messages: bool,
    /// Which engine runs it (for the request history); `None` when it is not known.
    pub engine: Option<EngineId>,
}

/// See [`Gateway::backend_handle`].
#[derive(Clone)]
pub struct BackendHandle(Arc<GwState>);

impl BackendHandle {
    /// Detaches the backend if (and only if) it is the instance on `port`. A newer instance that
    /// already took over is left alone.
    // Lock order invariant for `GwState`: always `backend` before `backend_generation`. Every
    // publication and clear path takes them in that order so concurrent backend swaps and
    // generation clears cannot deadlock.
    pub fn clear_if_port(&self, port: u16) -> bool {
        let mut b = self.0.backend.write().unwrap();
        if b.as_ref().is_some_and(|a| a.port == port) {
            *b = None;
            *self.0.backend_generation.write().unwrap() = None;
            true
        } else {
            false
        }
    }

    /// Detaches the backend only when it is still the publication tagged with `generation`.
    /// An older instance's late event must never detach a newer replacement, even when the
    /// replacement reused its port or alias.
    pub fn clear_if_generation(&self, generation: u64) -> bool {
        let mut b = self.0.backend.write().unwrap();
        let mut tag = self.0.backend_generation.write().unwrap();
        if *tag != Some(generation) {
            return false;
        }
        *b = None;
        *tag = None;
        true
    }
}

/// Process-local only. The signed request's one-use challenge carries this all the
/// way through admission. No routing token is put into headers, JSON or request logs.
struct DesktopChat {
    run: crate::host::AdoptedRun,
    model: String,
    port: u16,
    pid: u32,
}

impl DesktopChat {
    async fn current(&self, st: &GwState) -> bool {
        let Some(reg) = st.registry.read().unwrap().clone() else { return false };
        let Some(runner) = reg.runner_handle(&self.run.alias).await else { return false };
        // Compatibility fallback is appropriate for ordinary API clients, never for
        // a desktop request prepared for a particular runner.
        if !matches!(reg.snapshot().await.resolve(&self.model), IdResolution::Found(a) if a == self.run.alias) {
            return false;
        }
        let (view, token) = runner.view_with_token();
        let backend = st.backend.read().unwrap();
        token == self.run.runner_token() && view.is_published()
            && view.port == Some(self.port) && view.pid == Some(self.pid)
            && *st.backend_generation.read().unwrap() == Some(self.run.generation)
            && backend.as_ref().is_some_and(|b| b.alias == self.run.alias && b.port == self.port && b.engine == Some(EngineId::Polystrata))
    }
}

fn changed_chat(g: &mut LogGuard) -> Response {
    openai_error(503, Coded::new(Code::ChatNoModel), "The active model changed before dispatch.", "model_changed", g)
}

#[derive(Default)]
struct DiscoveredModels {
    request: u64,
    ids: Vec<String>,
}

struct GwState {
    backend: RwLock<Option<ActiveBackend>>,
    // Snapshot under backend, in that order. Each publication gets its own discovery results.
    discovered: RwLock<Arc<Mutex<DiscoveredModels>>>,
    /// Publication identity for a backend adopted from the desktop's instance registry. `None`
    /// for the supervisor's single-model flow and every untagged set_backend caller.
    backend_generation: RwLock<Option<u64>>,
    chat_generation: AtomicU64,
    log: Mutex<Option<File>>,
    mode: AtomicU8,
    http: reqwest::Client,
    audio: RwLock<audio::AudioHosts>,
    seq: AtomicU64,
    started: Instant,
    /// Where the gateway listens now (changes with [Gateway::rebind]).
    listen: RwLock<SocketAddr>,
    security: RwLock<Arc<SecurityConfig>>,
    /// Every request from another device is answered with 403 while this is set, whatever the keys say (see
    /// [`Gateway::refuse_remote`]).
    refuse_remote: AtomicBool,
    limiter: FailureLimiter,
    metrics: RwLock<Option<MetricsService>>,
    management: RwLock<Option<Arc<dyn Management>>>,
    /// What `POST /plinth/v1/shutdown` calls: the program that hosts the gateway (the CLI) asks itself to stop. Without
    /// one the route answers 501. See [`Gateway::set_shutdown_hook`].
    shutdown_hook: RwLock<Option<Arc<dyn Fn() + Send + Sync>>>,
    /// See [`GatewayConfig::local_token`]. Kept apart from `security`, so changing remote access never drops it.
    local_token: RwLock<Option<LocalToken>>,
    /// See [`GatewayConfig::api_thinking_off`]. Read once per inference request, so a settings change needs no restart.
    api_thinking_off: AtomicBool,
    /// The challenges handed out to programs on this PC that want to change something (see [`plinth_runtime::local_peer`]).
    challenges: plinth_runtime::local_peer::BoundChallenges<DesktopChat>,
    desktop_http: reqwest::Client,
    /// A consistent count and idle timestamp for each scope, including during cancellation.
    activity: Mutex<ActivityState>,
    /// Who has been asking, for the app's Settings and the `/admin` page: address, first and last request, count.
    clients: Mutex<HashMap<IpAddr, ClientInfo>>,
    /// The last access log lines, held in memory (50) so the page can show them without reading a file.
    recent: Mutex<VecDeque<String>>,
    /// See [`GatewayConfig::admin`].
    admin: RwLock<Option<Arc<dyn AdminActions>>>,
    /// The multi-instance registry (docs/instances-v1.md section 4): one runner and one queue
    /// per alias, owned by the host and handed to the gateway with [`Gateway::set_registry`].
    /// `None` is the 0.1.7 single-backend mode (`backend` above), unchanged.
    registry: RwLock<Option<InstanceRegistry>>,
    /// Which alias answers `/v1/messages` itself (docs/instances-v1.md section 4.3): the probe
    /// result is a **field of the instance**, so two instances may differ. Probed once per
    /// (alias, port) and kept — a relaunch lands on a new port and is probed again.
    native_messages: Mutex<HashMap<(String, u16), bool>>,
    /// How a definition becomes a launch (docs/instances-v1.md sections 2.3, 4.6): the host's own
    /// engine preparation, handed over with [`Gateway::set_launcher`]. Without one the registry's
    /// `start`/`restart` routes answer "not available in this mode"; routing, listing, `stop` and
    /// `logs` need no launcher.
    launcher: RwLock<Option<Arc<dyn InstanceLauncher>>>,
    /// Who may start an instance from a request, and how long that request waits (sections 5.3,
    /// 6.2); see [`GatewayAutoLoad`].
    auto_load: RwLock<GatewayAutoLoad>,
    /// One start in progress per alias (section 5.3's single flight): the request that first named
    /// a stopped instance starts it in a detached task, and every request that arrives while it
    /// starts waits on the same value instead of starting a second one.
    start_flights: Mutex<HashMap<String, StartFlight>>,
    /// Logged-in `/admin` pages (0.1.8): the cookie, the CSRF token, the timeouts.
    sessions: session::Sessions,
    chat_sessions: session::Sessions,
    chat_login: session::LoginLimiter,
    /// Wrong management keys per client address, for the login route.
    login: session::LoginLimiter,
    /// What changed through the management API, newest last.
    audit: session::Audit,
    /// The cards and their memory, probed at most every ten seconds and only when the metrics service has no sample.
    gpu_cache: Mutex<Option<(Instant, Value)>>,
}

/// One instance start in progress, shared by the requests that named that alias while it ran
/// (section 5.3). The value is `None` until the start finishes; `Err` is the refusal it ended with,
/// verbatim, so every request that waited reads the same answer.
#[derive(Clone)]
struct StartFlight {
    rx: tokio::sync::watch::Receiver<Option<std::result::Result<(), ManageError>>>,
}

/// One client address that has used the gateway.
#[derive(Debug, Clone)]
pub struct ClientInfo {
    pub ip: IpAddr,
    pub remote: bool,
    pub requests: u64,
    pub first_seen: Instant,
    pub last_seen: Instant,
    pub last_path: String,
}

impl ClientInfo {
    fn json(&self) -> Value {
        json!({
            "ip": self.ip.to_string(),
            "remote": self.remote,
            "requests": self.requests,
            "last_seen_secs": self.last_seen.elapsed().as_secs(),
            "last_path": self.last_path,
        })
    }
}

/// Bounds for what the state keeps: 256 client addresses and 50 log lines. A flood of addresses cannot grow memory.
const MAX_CLIENTS: usize = 256;
const MAX_RECENT_LINES: usize = 50;

impl GwState {
    fn replace_security(&self, next: Arc<SecurityConfig>) {
        let mut current = self.security.write().unwrap();
        if chat::access_changed(&current, &next) {
            self.chat_sessions.clear();
        }
        *current = next;
    }

    fn note_client(&self, ip: IpAddr, remote: bool, path: &str) {
        let mut m = self.clients.lock().unwrap();
        if m.len() >= MAX_CLIENTS && !m.contains_key(&ip) {
            // drop the least recently seen address
            if let Some(oldest) = m.iter().min_by_key(|(_, c)| c.last_seen).map(|(k, _)| *k) {
                m.remove(&oldest);
            }
        }
        let e = m.entry(ip).or_insert_with(|| ClientInfo { ip, remote, requests: 0, first_seen: Instant::now(), last_seen: Instant::now(), last_path: String::new() });
        e.requests += 1;
        e.last_seen = Instant::now();
        e.last_path = path.to_string();
    }

    /// The gateway-side auto-load values in force now (sections 5.3, 6.2).
    fn auto_load(&self) -> GatewayAutoLoad {
        *self.auto_load.read().unwrap()
    }

    fn push_line(&self, line: String) {
        let mut r = self.recent.lock().unwrap();
        if r.len() >= MAX_RECENT_LINES {
            r.pop_front();
        }
        r.push_back(line);
    }

    fn clients_json(&self) -> Value {
        let mut v: Vec<ClientInfo> = self.clients.lock().unwrap().values().cloned().collect();
        v.sort_by(|a, b| b.last_seen.cmp(&a.last_seen));
        Value::Array(v.iter().map(ClientInfo::json).collect())
    }
}

/// How busy the gateway is, see [Gateway::activity].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Activity {
    /// Inference requests, including configured audio routes, that have not finished.
    pub in_flight: u64,
    /// Time since the last such request started or finished.
    pub idle_for: Duration,
}

#[derive(Clone, Copy)]
enum Inference {
    Text,
    Audio,
}

struct ActivityState {
    in_flight: u64,
    last: Instant,
    text_in_flight: u64,
    last_text: Instant,
}

impl ActivityState {
    fn new() -> Self {
        let now = Instant::now();
        Self { in_flight: 0, last: now, text_in_flight: 0, last_text: now }
    }

    fn start(&mut self, kind: Inference) {
        self.in_flight += 1;
        if matches!(kind, Inference::Text) {
            self.text_in_flight += 1;
        }
        self.touch(kind);
    }

    fn finish(&mut self, kind: Inference) {
        self.in_flight -= 1;
        if matches!(kind, Inference::Text) {
            self.text_in_flight -= 1;
        }
        self.touch(kind);
    }

    fn touch(&mut self, kind: Inference) {
        self.last = Instant::now();
        if matches!(kind, Inference::Text) {
            self.last_text = self.last;
        }
    }
}

/// One accept loop: the address it holds, the signal that stops it, and its task.
struct Serving {
    addr: SocketAddr,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<()>,
}

pub struct Gateway {
    audio_slots: [audio::Slot; 2],
    state: Arc<GwState>,
    app: Router,
    serving: Mutex<Serving>,
    /// Accept loops that were replaced by [`Gateway::rebind`] and finish their open requests.
    draining: Mutex<Vec<tokio::task::JoinHandle<()>>>,
    /// One rebind at a time.
    rebinding: tokio::sync::Mutex<()>,
    /// The accept loop was stopped on purpose ([`Gateway::close_listener`]) or could not be put back: nothing listens.
    closed: AtomicBool,
    /// Test hook: binding this address inside [`Gateway::rebind`] fails.
    bind_fault: Mutex<Option<SocketAddr>>,
}

/// The rules for a listen address: loopback needs nothing, any other address needs remote mode (with a key)
/// and has to belong to this PC.
fn check_listen(listen: SocketAddr, security: &SecurityConfig) -> Result<()> {
    let ip = listen.ip();
    if !ip.is_loopback() {
        if !security.remote {
            return Err(Error::Gateway(format!(
                "{listen} is not a loopback address; the gateway only listens on 127.0.0.1 or ::1 unless remote access is turned on (with an access key)"
            )));
        }
        if !ip.is_unspecified() && !crate::net::is_local_address(ip) {
            return Err(Error::Gateway(format!("{ip} is not an address of this PC; use 0.0.0.0 or the address of one of its network adapters")));
        }
    }
    Ok(())
}

fn bind_checked(listen: SocketAddr) -> Result<tokio::net::TcpListener> {
    // A gateway that other devices can reach holds its port exclusively (see `bind_listener`).
    bind_listener(listen, !listen.ip().is_loopback()).map_err(|e| Error::Gateway(format!("cannot listen on {listen}: {e} (is another program using this port?)")))
}

fn spawn_serving(listener: tokio::net::TcpListener, app: Router) -> Result<Serving> {
    let addr = listener.local_addr().map_err(|e| Error::Gateway(e.to_string()))?;
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
            .with_graceful_shutdown(async {
                let _ = rx.await;
            })
            .await;
    });
    Ok(Serving { addr, stop: Some(tx), task })
}

impl Gateway {
    /// Binds and starts serving.
    ///
    /// A loopback address needs nothing else. Any other address (`0.0.0.0`, or the address of one
    /// of this PC's network adapters) is refused unless `cfg.security.remote` is on with an access
    /// key: remote mode never starts without one.
    pub async fn start(cfg: GatewayConfig) -> Result<Self> {
        cfg.security.validate()?;
        check_listen(cfg.listen, &cfg.security)?;
        let listener = bind_checked(cfg.listen)?;
        let addr = listener.local_addr().map_err(|e| Error::Gateway(e.to_string()))?;
        let state = Arc::new(GwState {
            backend: RwLock::new(None),
            discovered: RwLock::new(Default::default()),
            backend_generation: RwLock::new(None),
            chat_generation: AtomicU64::new(0),
            log: Mutex::new(None),
            mode: AtomicU8::new(cfg.messages_mode as u8),
            audio: RwLock::new(Default::default()),
            http: crate::download::http_client_builder()
                .connect_timeout(Duration::from_secs(5))
                .no_proxy()
                .build()
                .map_err(|e| Error::Gateway(e.to_string()))?,
            seq: AtomicU64::new(1),
            started: Instant::now(),
            listen: RwLock::new(addr),
            security: RwLock::new(Arc::new(cfg.security.clone())),
            refuse_remote: AtomicBool::new(false),
            limiter: FailureLimiter::default(),
            metrics: RwLock::new(None),
            management: RwLock::new(None),
            shutdown_hook: RwLock::new(None),
            local_token: RwLock::new(cfg.local_token.clone()),
            api_thinking_off: AtomicBool::new(cfg.api_thinking_off),
            challenges: Default::default(),
            // Each bound POST must use one fresh socket. Never redirect or replay it
            // onto another connection after checking the owner of the connected port.
            desktop_http: crate::download::http_client_builder()
                .http1_only().no_proxy().pool_max_idle_per_host(0)
                .connect_timeout(Duration::from_secs(5))
                .redirect(reqwest::redirect::Policy::none()).retry(reqwest::retry::never())
                .build().map_err(|e| Error::Gateway(e.to_string()))?,
            activity: Mutex::new(ActivityState::new()),
            clients: Mutex::new(HashMap::new()),
            recent: Mutex::new(VecDeque::new()),
            admin: RwLock::new(cfg.admin.clone()),
            registry: RwLock::new(None),
            native_messages: Mutex::new(HashMap::new()),
            launcher: RwLock::new(None),
            auto_load: RwLock::new(GatewayAutoLoad::default()),
            start_flights: Mutex::new(HashMap::new()),
            sessions: session::Sessions::default(),
            chat_sessions: session::Sessions::default(),
            chat_login: session::LoginLimiter::default(),
            login: session::LoginLimiter::default(),
            audit: session::Audit::default(),
            gpu_cache: Mutex::new(None),
        });
        if let Some((idle, life)) = cfg.session_timings {
            state.sessions.set_timings(idle, life);
            state.chat_sessions.set_timings(idle, life);
        }
        let app = Router::new().fallback(handle).with_state(state.clone());
        let serving = spawn_serving(listener, app.clone())?;
        let gw = Self { audio_slots: Default::default(), state, app, serving: Mutex::new(serving), draining: Mutex::new(Vec::new()), rebinding: tokio::sync::Mutex::new(()), closed: AtomicBool::new(false), bind_fault: Mutex::new(None) };
        gw.set_access_log(cfg.access_log.as_deref())?;
        Ok(gw)
    }

    /// The address the gateway listens on now.
    pub fn addr(&self) -> SocketAddr {
        self.serving.lock().unwrap().addr
    }

    /// From now on every request from another device is refused with 403, before keys are looked at. This is the first
    /// thing to do when a remote-access change cannot be kept: it takes effect at once and needs no bind. A successful
    /// [`rebind`](Self::rebind) lifts it again (the new address and keys are then the rule).
    pub fn refuse_remote(&self) {
        self.state.refuse_remote.store(true, Ordering::SeqCst);
    }

    /// Whether other devices are being refused (see [`refuse_remote`](Self::refuse_remote)).
    pub fn remote_refused(&self) -> bool {
        self.state.refuse_remote.load(Ordering::SeqCst)
    }

    /// Stops accepting connections on every address and refuses remote requests. Requests being answered finish. A later
    /// [`rebind`](Self::rebind) opens the gateway again.
    pub fn close_listener(&self) {
        self.refuse_remote();
        self.closed.store(true, Ordering::SeqCst);
        self.stop_current();
    }

    /// False after [`close_listener`](Self::close_listener) or a rebind that left nothing listening.
    pub fn is_listening(&self) -> bool {
        !self.closed.load(Ordering::SeqCst)
    }

    #[doc(hidden)]
    pub fn fail_binding_for_tests(&self, addr: Option<SocketAddr>) {
        *self.bind_fault.lock().unwrap() = addr;
    }

    fn bind_for_rebind(&self, addr: SocketAddr) -> Result<tokio::net::TcpListener> {
        if *self.bind_fault.lock().unwrap() == Some(addr) {
            return Err(Error::Gateway(format!("cannot listen on {addr}: simulated bind failure")));
        }
        bind_checked(addr)
    }

    /// Whether remote mode is on (keys required).
    pub fn remote_enabled(&self) -> bool {
        self.state.security.read().unwrap().remote
    }

    /// Replaces the keys and limits while the gateway runs. The listen address does not change here
    /// (see [`Gateway::rebind`]); turning remote mode on while bound to loopback is fine,
    /// turning it off while bound to another address is refused.
    ///
    /// A replaced (or removed) access or management key ends every `/admin` session at once: a session proved the old
    /// key at login, so it must not keep management rights for a key that no longer works (0.1.9). The next request that
    /// changes something answers 401 and the page asks for the new key; nothing overlaps.
    pub fn set_security(&self, cfg: SecurityConfig) -> Result<()> {
        cfg.validate()?;
        if !cfg.remote && !self.addr().ip().is_loopback() {
            return Err(Error::Gateway("remote access cannot be switched off while the gateway listens on a non-loopback address; use rebind to move it to 127.0.0.1".into()));
        }
        let keys_changed = {
            let cur = self.state.security.read().unwrap();
            keys_changed(&cur, &cfg)
        };
        self.state.replace_security(Arc::new(cfg));
        if keys_changed {
            self.state.sessions.clear();
        }
        Ok(())
    }

    /// Moves the gateway to another listen address together with its security settings, without
    /// touching the model engine: turning remote access on or off no longer needs a restart. Returns the
    /// address now in use (useful when `listen` has port 0).
    ///
    /// * The same rules as [`Gateway::start`] apply (`listen` is loopback, or remote mode is on with a key and
    ///   the address belongs to this PC). On any error nothing has changed and the old address still serves.
    /// * Requests that are being answered finish on the old connection; the old port stops accepting at once.
    /// * When only the address part changes (`127.0.0.1:P` to `0.0.0.0:P`) the old listener is closed before
    ///   the new one binds, because Windows refuses two listeners on one port; if the new bind then fails, the
    ///   old address is bound again.
    /// * The new settings take effect before a wider address starts accepting (a key is always required first),
    ///   and after the old non-loopback listener has stopped when remote mode is switched off.
    pub async fn rebind(&self, listen: SocketAddr, security: SecurityConfig) -> Result<SocketAddr> {
        security.validate()?;
        check_listen(listen, &security)?;
        let _one_at_a_time = self.rebinding.lock().await;
        let old_addr = self.addr();
        let old_security = self.state.security.read().unwrap().clone();
        let new_security = Arc::new(security);
        let keys_changed = keys_changed(&old_security, &new_security);
        if listen == old_addr && self.is_listening() {
            self.state.replace_security(new_security);
            if keys_changed {
                self.state.sessions.clear();
            }
            self.state.refuse_remote.store(false, Ordering::SeqCst);
            return Ok(old_addr);
        }
        // Keys first when the new settings are the stricter ones; the old listener stays fine under them.
        let stricter_first = new_security.remote;
        if stricter_first {
            self.state.replace_security(new_security.clone());
        }
        let restore = |gw: &Self| {
            if stricter_first {
                gw.state.replace_security(old_security.clone());
            }
        };
        let (new_serving, closed_old) = match self.bind_for_rebind(listen) {
            Ok(l) => (spawn_serving(l, self.app.clone()), false),
            Err(first_error) if listen.port() != 0 && listen.port() == old_addr.port() => {
                // same port, other address: the old listener has to go first
                self.stop_current();
                let mut bound = None;
                for _ in 0..60 {
                    match self.bind_for_rebind(listen) {
                        Ok(l) => {
                            bound = Some(l);
                            break;
                        }
                        Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
                    }
                }
                match bound {
                    Some(l) => (spawn_serving(l, self.app.clone()), true),
                    None if !old_addr.ip().is_loopback() && listen.ip().is_loopback() => {
                        // This was a move from an address that other devices can reach to this PC only. The old listener is
                        // already gone; it is never put back: a gateway that cannot be narrowed stays closed.
                        restore(self);
                        self.closed.store(true, Ordering::SeqCst);
                        self.state.refuse_remote.store(true, Ordering::SeqCst);
                        return Err(Error::Gateway(format!("{first_error}; the gateway is closed (not listening) instead of returning to {old_addr}: call rebind again")));
                    }
                    None => {
                        // put the old address back
                        let mut back = None;
                        for _ in 0..60 {
                            match bind_checked(old_addr) {
                                Ok(l) => {
                                    back = Some(l);
                                    break;
                                }
                                Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
                            }
                        }
                        restore(self);
                        return Err(match back.map(|l| spawn_serving(l, self.app.clone())) {
                            Some(Ok(s)) => {
                                let old = std::mem::replace(&mut *self.serving.lock().unwrap(), s);
                                self.draining.lock().unwrap().push(old.task);
                                first_error
                            }
                            _ => Error::Gateway(format!("{first_error}; the old address {old_addr} could not be bound again either, so the gateway is not listening: call rebind again")),
                        });
                    }
                }
            }
            Err(e) => {
                restore(self);
                return Err(e);
            }
        };
        let new_serving = match new_serving {
            Ok(s) => s,
            Err(e) => {
                restore(self);
                return Err(e);
            }
        };
        let new_addr = new_serving.addr;
        let old = std::mem::replace(&mut *self.serving.lock().unwrap(), new_serving);
        // the old accept loop stops taking connections and ends when its open requests are done
        if !closed_old {
            if let Some(tx) = old.stop {
                let _ = tx.send(());
            }
        }
        {
            let mut d = self.draining.lock().unwrap();
            d.retain(|h| !h.is_finished());
            d.push(old.task);
        }
        self.invalidate_audio_starts();
        *self.state.listen.write().unwrap() = new_addr;
        if !stricter_first {
            self.state.replace_security(new_security);
        }
        if keys_changed {
            self.state.sessions.clear();
        }
        self.closed.store(false, Ordering::SeqCst);
        self.state.refuse_remote.store(false, Ordering::SeqCst);
        Ok(new_addr)
    }

    fn invalidate_audio_starts(&self) {
        for slot in &self.audio_slots {
            slot.invalidate();
        }
    }

    /// Tells the current accept loop to stop taking connections (it keeps serving open requests).
    fn stop_current(&self) {
        self.invalidate_audio_starts();
        let mut s = self.serving.lock().unwrap();
        if let Some(tx) = s.stop.take() {
            let _ = tx.send(());
        }
    }
    /// Points the gateway at a (new) engine instance, or at nothing.
    pub fn set_backend(&self, b: Option<ActiveBackend>) {
        self.set_backend_tagged(b, None);
    }

    /// Points the gateway at a backend together with the unique generation of the adopted
    /// publication it belongs to (or `None` for the ordinary supervisor flow). A clear by an old
    /// generation cannot detach a newer backend.
    pub fn set_backend_tagged(&self, b: Option<ActiveBackend>, generation: Option<u64>) {
        let mut backend = self.state.backend.write().unwrap();
        let mut tag = self.state.backend_generation.write().unwrap();
        self.state.chat_generation.fetch_add(1, Ordering::SeqCst);
        *self.state.discovered.write().unwrap() = Default::default();
        *backend = b;
        *tag = if backend.is_some() { generation } else { None };
    }

    /// Detaches the backend only if it is the publication tagged with `generation`. Returns
    /// whether it was that publication.
    pub fn clear_backend_if_generation(&self, generation: u64) -> bool {
        self.backend_handle().clear_if_generation(generation)
    }

    /// The publication generation of the current backend, when it was tagged.
    pub fn backend_generation(&self) -> Option<u64> {
        *self.state.backend_generation.read().unwrap()
    }

    /// A cheap handle that can detach a backend from another task, for example one that listens to
    /// supervisor events.
    pub fn backend_handle(&self) -> BackendHandle {
        BackendHandle(self.state.clone())
    }

    pub fn backend(&self) -> Option<ActiveBackend> {
        self.state.backend.read().unwrap().clone()
    }

    /// Hands the gateway the multi-instance registry (docs/instances-v1.md section 4): routing
    /// by `model` (section 4.1) and by `/i/<alias>/` path (section 3), the `/v1/models` listing
    /// from the one routing map (section 4.2), and per-instance queueing (section 5) all read it.
    /// Without one the gateway keeps its 0.1.7 single-backend behaviour (`set_backend`) exactly.
    /// `None` removes it again (the host's shutdown path).
    pub fn set_registry(&self, r: Option<InstanceRegistry>) {
        *self.state.registry.write().unwrap() = r;
    }

    /// The registry this gateway routes through, if the host attached one.
    pub fn registry(&self) -> Option<InstanceRegistry> {
        self.state.registry.read().unwrap().clone()
    }

    /// Hands the gateway the way a definition becomes a launch (docs/instances-v1.md sections 2.3
    /// and 4.6). The gateway itself has no adapter and no build, so the per-alias `start` and
    /// `restart` management routes ask this value and never prepare anything themselves. Without
    /// one those two routes answer `not_implemented_here`; every other instance route works.
    pub fn set_launcher(&self, l: Option<Arc<dyn InstanceLauncher>>) {
        *self.state.launcher.write().unwrap() = l;
    }

    /// The launcher the host attached, if any.
    pub fn launcher(&self) -> Option<Arc<dyn InstanceLauncher>> {
        self.state.launcher.read().unwrap().clone()
    }

    /// The gateway-side auto-load values (sections 5.3, 6.2). Without one, 0.1.7's defaults apply:
    /// a request from another device starts nothing, and a request waits 120 seconds.
    pub fn set_auto_load(&self, cfg: GatewayAutoLoad) {
        *self.state.auto_load.write().unwrap() = cfg;
    }

    /// The auto-load values this gateway answers by now.
    pub fn auto_load(&self) -> GatewayAutoLoad {
        *self.state.auto_load.read().unwrap()
    }

    /// All inference requests, including independent audio hosts.
    pub fn activity(&self) -> Activity {
        let a = self.state.activity.lock().unwrap();
        Activity { in_flight: a.in_flight, idle_for: a.last.elapsed() }
    }

    /// Only requests using the text backend can keep an auto-loaded model busy.
    pub(crate) fn text_activity(&self) -> Activity {
        let a = self.state.activity.lock().unwrap();
        Activity { in_flight: a.text_in_flight, idle_for: a.last_text.elapsed() }
    }

    /// Counts as activity now (a model that just became ready, a speed test).
    pub fn touch_activity(&self) {
        self.state.activity.lock().unwrap().touch(Inference::Text);
    }

    pub fn set_messages_mode(&self, m: MessagesMode) {
        self.state.mode.store(m as u8, Ordering::Relaxed);
    }

    /// From now on an inference request that says nothing about reasoning gets no thinking (the Settings switch, off by
    /// default). Requests that ask for thinking keep it. See [`GatewayConfig::api_thinking_off`].
    pub fn set_api_thinking_off(&self, off: bool) {
        self.state.api_thinking_off.store(off, Ordering::Relaxed);
    }

    /// Where per-request records and model state go. Without it the gateway still works and just
    /// records nothing.
    pub fn set_metrics(&self, m: Option<MetricsService>) {
        *self.state.metrics.write().unwrap() = m;
    }

    /// What answers the management API (`/plinth/v1/models`, `/models/load`, `/stop`). Without it
    /// those routes say 501 "not available here".
    pub fn set_management(&self, m: Option<Arc<dyn Management>>) {
        *self.state.management.write().unwrap() = m;
    }

    /// Lets a request to `POST /plinth/v1/shutdown` ask the program that hosts this gateway to stop (the CLI's `plinth stop`).
    /// The route is for this PC only: a request from another device is refused with 403 whatever its keys say, so
    /// switching on remote management does not let a remote device end the process. `None` removes the hook.
    pub fn set_shutdown_hook(&self, hook: Option<Arc<dyn Fn() + Send + Sync>>) {
        *self.state.shutdown_hook.write().unwrap() = hook;
    }

    /// Every client address that has used the gateway, most recent first.
    pub fn clients(&self) -> Value {
        self.state.clients_json()
    }

    /// What the program behind the `/admin` page can do. See [`AdminActions`].
    pub fn set_admin_actions(&self, a: Option<Arc<dyn AdminActions>>) {
        *self.state.admin.write().unwrap() = a;
    }

    /// Sets (or removes) the local management token after the gateway started. See [`GatewayConfig::local_token`].
    pub fn set_local_token(&self, t: Option<LocalToken>) {
        *self.state.local_token.write().unwrap() = t;
    }

    pub async fn desktop_chat_current(&self, run: &crate::host::AdoptedRun, model: &str, port: u16, pid: u32) -> bool {
        DesktopChat { run: run.clone(), model: model.to_owned(), port, pid }.current(&self.state).await
    }

    /// Bind a desktop chat to this gateway's outstanding proof before sending it.
    pub fn bind_desktop_chat(&self, proof: &str, run: crate::host::AdoptedRun, model: String, port: u16, pid: u32) -> bool {
        self.state.challenges.bind(proof, DesktopChat { run, model, port, pid })
    }

    /// How long a challenge for a state-changing request stays valid (30 s). Tests use a short time.
    #[doc(hidden)]
    pub fn set_challenge_ttl(&self, ttl: Duration) {
        self.state.challenges.set_ttl(ttl);
    }

    /// How many wrong management keys lock an address, inside what window, for how long. Tests use a short policy.
    #[doc(hidden)]
    pub fn set_login_policy(&self, max: u32, window: Duration, lock: Duration) {
        self.state.login.set_policy(max, window, lock);
    }

    /// Starts a new access log file (append mode). `None` turns logging off.
    pub fn set_access_log(&self, path: Option<&Path>) -> Result<()> {
        let f = match path {
            Some(p) => Some(
                OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(p)
                    .map_err(|source| Error::Io { path: p.to_path_buf(), source })?,
            ),
            None => None,
        };
        *self.state.log.lock().unwrap() = f;
        Ok(())
    }

    pub async fn shutdown(self) {
        // Invalidate detached launches before waiting for HTTP drains.
        self.invalidate_audio_starts();
        let Gateway { serving, draining, audio_slots, .. } = self;
        let Serving { stop, task, .. } = serving.into_inner().unwrap();
        if let Some(tx) = stop {
            let _ = tx.send(());
        }
        let mut tasks = draining.into_inner().unwrap();
        tasks.push(task);
        // Open SSE connections would keep a graceful shutdown waiting; give them a moment.
        for mut t in tasks {
            if tokio::time::timeout(Duration::from_secs(3), &mut t).await.is_err() {
                t.abort();
            }
        }
        for slot in audio_slots {
            if let Err(e) = slot.stop().await {
                eprintln!("plinth: {e}");
            }
        }
    }
}

/// True unless the engine answers 404/405/501 for `/v1/messages`. Sends a request that is invalid
/// on purpose, so nothing is generated.
pub async fn probe_native_messages(port: u16) -> bool {
    let Ok(c) = crate::download::http_client_builder().timeout(Duration::from_secs(5)).no_proxy().build() else {
        return false;
    };
    match c
        .post(format!("http://127.0.0.1:{port}/v1/messages"))
        .json(&json!({"model": "probe", "max_tokens": 1, "messages": []}))
        .send()
        .await
    {
        Ok(r) => !matches!(r.status().as_u16(), 404 | 405 | 501),
        Err(_) => false,
    }
}

// ---------------------------------------------------------------------------------------------
// request handling

#[derive(Default)]
struct Entry {
    id: u64,
    method: String,
    path: String,
    status: u16,
    stream: bool,
    model: Option<String>,
    backend_port: Option<u16>,
    translated: bool,
    error: Option<String>,
    bytes: u64,
    aborted: bool,
    client: Option<IpAddr>,
    remote: bool,
    auth: Option<&'static str>,
    /// Recorded at admission and retained until the response or cancelled stream drops.
    record: Option<Inference>,
    prompt_chars: u64,
    alias: Option<String>,
    /// Which precedence row routed this request (`id`, `default`, `compat`, `path`), for the
    /// access log (docs/instances-v1.md sections 4.1, 3). `None` in single-backend mode.
    route_kind: Option<&'static str>,
    engine: Option<EngineId>,
    tap: Option<Arc<Mutex<UsageTap>>>,
    inflight: Option<InFlight>,
    /// What the live view of this request reads (see [LiveCell]).
    live: Option<Arc<Mutex<LiveCell>>>,
}

/// Shared between a running request and the closure that describes it to MetricsService::live_requests.
#[derive(Default)]
struct LiveCell {
    stream: bool,
    prompt_chars: u64,
    tap: Option<Arc<Mutex<UsageTap>>>,
}

/// Writes the access log line and the request record when dropped, so a streaming response that
/// the client abandons is still logged (with `client_aborted`).
struct LogGuard {
    st: Arc<GwState>,
    desktop_chat: Option<DesktopChat>,
    entry: Entry,
    started: Instant,
    ts_ms: i64,
    done: bool,
}

impl LogGuard {
    fn new(st: &Arc<GwState>, method: &Method, path: &str, peer: IpAddr) -> Self {
        let peer = peer.to_canonical();
        Self {
            st: st.clone(),
            desktop_chat: None,
            entry: Entry {
                id: st.seq.fetch_add(1, Ordering::Relaxed),
                method: method.to_string(),
                path: path.to_string(),
                client: Some(peer),
                remote: !peer.is_loopback(),
                ..Default::default()
            },
            started: Instant::now(),
            ts_ms: metrics::now_ms(),
            done: false,
        }
    }

    /// Counts the request as running and has its record written when it ends.
    fn start_recording(&mut self, kind: Inference, prompt_chars: u64, backend: Option<&ActiveBackend>) {
        self.entry.record = Some(kind);
        self.st.activity.lock().unwrap().start(kind);
        self.entry.prompt_chars = prompt_chars;
        self.entry.alias = backend.map(|b| b.alias.clone());
        self.entry.engine = backend.and_then(|b| b.engine);
        if let Some(m) = self.st.metrics.read().unwrap().as_ref() {
            let inflight = m.begin_request();
            let cell = Arc::new(Mutex::new(LiveCell { prompt_chars, ..Default::default() }));
            let (id, ts_ms, remote, path, started, c) = (self.entry.id, self.ts_ms, self.entry.remote, self.entry.path.clone(), self.started, cell.clone());
            inflight.set_live(Arc::new(move || {
                let (stream, prompt_chars, tap) = {
                    let c = c.lock().unwrap();
                    (c.stream, c.prompt_chars, c.tap.clone())
                };
                let snap = tap.map(|t| t.lock().unwrap().live());
                let generating = snap.as_ref().is_some_and(|s| s.first_token_ms.is_some());
                let (prompt_tokens, estimated) = match snap.as_ref().and_then(|s| s.prompt_tokens) {
                    Some(p) => (Some(p), false),
                    None if prompt_chars > 0 => (Some(usage::estimate_tokens(prompt_chars)), true),
                    None => (None, false),
                };
                let decode_tps = snap.as_ref().and_then(|s| s.decode_tps);
                metrics::LiveRequest {
                    id,
                    ts_ms,
                    remote,
                    path: path.clone(),
                    stream,
                    elapsed_ms: started.elapsed().as_millis() as u64,
                    phase: if generating { metrics::LivePhase::Generating } else { metrics::LivePhase::Waiting },
                    prompt_tokens,
                    prompt_tokens_estimated: estimated,
                    output_tokens: snap.as_ref().map_or(0, |s| s.completion_tokens.unwrap_or(0).max(s.text_frames)),
                    ttft_ms: snap.as_ref().and_then(|s| s.first_token_ms),
                    decode_tps,
                    speed_source: decode_tps.map(|_| "chunks".to_string()),
                }
            }));
            self.entry.inflight = Some(inflight);
            self.entry.live = Some(cell);
        }
    }

    /// What the live view needs to know once the body has been read.
    fn describe_live(&self, stream: bool, prompt_chars: u64) {
        if let Some(c) = &self.entry.live {
            let mut c = c.lock().unwrap();
            c.stream = stream;
            c.prompt_chars = prompt_chars;
        }
    }

    /// A tap that reads token counts out of the engine's answer as it passes.
    fn attach_tap(&mut self, stream: bool) -> Option<Arc<Mutex<UsageTap>>> {
        if self.entry.record.is_none() {
            return None;
        }
        let t = Arc::new(Mutex::new(UsageTap::new(stream, self.started)));
        self.entry.tap = Some(t.clone());
        if let Some(c) = &self.entry.live {
            c.lock().unwrap().tap = Some(t.clone());
        }
        Some(t)
    }
}

impl Drop for LogGuard {
    fn drop(&mut self) {
        let e = &self.entry;
        let ms = self.started.elapsed().as_millis() as u64;
        // The client left before the answer was complete, or the connection was dropped while we still waited for
        // the engine (no status yet: 499, the code nginx uses for the same thing).
        let cancelled = e.aborted || !self.done;
        let status = if cancelled && e.status == 0 { 499 } else { e.status };
        let result = if cancelled {
            RequestResult::Cancelled
        } else if e.error.is_some() || status >= 400 {
            RequestResult::Error
        } else {
            RequestResult::Ok
        };
        let line = json!({
            "ts": utc_iso(SystemTime::now()),
            "id": e.id,
            "method": e.method,
            "path": e.path,
            "status": status,
            "ms": ms,
            "stream": e.stream,
            "model": e.model,
            "backend_port": e.backend_port,
            "alias": e.alias,
            "route": e.route_kind,
            "translated": e.translated,
            "bytes_out": e.bytes,
            "client_aborted": cancelled,
            "error": e.error,
            "client": e.client.map(|c| c.to_string()),
            "remote": e.remote,
            "auth": e.auth,
        });
        self.st.push_line(line.to_string());
        if let Some(f) = self.st.log.lock().unwrap().as_mut() {
            let _ = writeln!(f, "{line}");
        }
        if let Some(kind) = e.record {
            self.st.activity.lock().unwrap().finish(kind);
            if let Some(m) = self.st.metrics.read().unwrap().clone() {
                let mut rec = RequestRecord {
                    ts_ms: self.ts_ms,
                    time: utc_iso(crate::metrics::store::ms_to_time(self.ts_ms)),
                    client: e.client.map(|c| c.to_string()).unwrap_or_default(),
                    remote: e.remote,
                    model: e.alias.clone(),
                    requested_model: e.model.clone(),
                    engine: e.engine.map(|x| x.as_str().to_string()),
                    method: e.method.clone(),
                    path: e.path.clone(),
                    stream: e.stream,
                    translated: e.translated,
                    total_ms: ms,
                    status,
                    error: e.error.clone(),
                    client_aborted: cancelled,
                    result,
                    ..Default::default()
                };
                match &e.tap {
                    Some(t) => {
                        let mut t = t.lock().unwrap();
                        t.finish();
                        usage::fill_record(&mut rec, &t, e.prompt_chars);
                    }
                    None => usage::fill_record(&mut rec, &UsageTap::new(false, self.started), e.prompt_chars),
                }
                m.record_request(rec);
            }
        }
        // `entry.inflight` drops after this, so the model state returns to "ready" after the record exists
    }
}

type ByteStream = Pin<Box<dyn Stream<Item = std::result::Result<Bytes, std::io::Error>> + Send>>;

/// Counts bytes and marks the log entry complete when the stream ends. `permit` is the
/// instance's queue slot (section 5): held from admission to the end of the stream, so a
/// streamed answer keeps the slot and a client that abandons the stream releases it when this
/// stream is dropped.
struct Guarded {
    inner: ByteStream,
    guard: Option<LogGuard>,
    /// The instance's queue slot (section 5), held for its `Drop`: the slot lives exactly as
    /// long as the body does, so a client that abandons the stream returns it to the next
    /// waiter instead of leaking it.
    _permit: Option<QueuePermit>,
}

impl Stream for Guarded {
    type Item = std::result::Result<Bytes, std::io::Error>;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let p = self.inner.as_mut().poll_next(cx);
        if let Some(g) = self.guard.as_mut() {
            match &p {
                Poll::Ready(Some(Ok(b))) => g.entry.bytes += b.len() as u64,
                Poll::Ready(Some(Err(e))) => {
                    g.entry.error = Some(format!("stream error: {e}"));
                    g.done = true;
                }
                Poll::Ready(None) => g.done = true,
                Poll::Pending => {}
            }
        }
        p
    }
}

/// The host part of a `Host` header or an origin's authority, without port and brackets, lower-case, without a trailing dot.
fn host_name(h: &str) -> String {
    let h = h.trim();
    let host = if let Some(rest) = h.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        h.rsplit_once(':').map_or(h, |(a, b)| if b.chars().all(|c| c.is_ascii_digit()) { a } else { h })
    };
    host.trim_end_matches('.').to_ascii_lowercase()
}

fn is_local_host(h: &str) -> bool {
    matches!(host_name(h).as_str(), "127.0.0.1" | "localhost" | "::1" | "tauri.localhost")
}

/// This PC's own names on the network, besides its IP addresses: `COMPUTERNAME` and the mDNS/NetBIOS spellings a client
/// may use (`mypc.local`, `mypc.lan`, `mypc.home.arpa`). An arbitrary host name is not accepted: that is what a DNS
/// rebinding attack sends.
fn is_pc_name(host: &str) -> bool {
    for var in ["COMPUTERNAME", "HOSTNAME"] {
        if let Ok(name) = std::env::var(var) {
            let n = name.trim().trim_end_matches('.').to_ascii_lowercase();
            if !n.is_empty() && (host == n || ["local", "lan", "home.arpa"].iter().any(|s| host == format!("{n}.{s}"))) {
                return true;
            }
        }
    }
    false
}

/// True when a `Host` header names this PC in a way a browser on the LAN legitimately could: loopback names, this PC's
/// LAN addresses, or this PC's own name. Used to stop DNS rebinding also when no key is required.
fn host_is_allowed(h: &str, sec: &SecurityConfig) -> bool {
    if is_local_host(h) {
        return true;
    }
    if !sec.remote {
        return false;
    }
    let name = host_name(h);
    let ip: Option<IpAddr> = name.parse().ok();
    if let Some(ip) = ip {
        return crate::net::is_local_address(ip) || security::is_private_lan(ip);
    }
    is_pc_name(&name)
}

/// The origin's host: `http://192.168.1.5:17870` → `192.168.1.5`.
fn origin_host(o: &str) -> Option<&str> {
    o.strip_prefix("http://").or_else(|| o.strip_prefix("https://")).or_else(|| o.strip_prefix("tauri://"))
}

fn allowed_origin(o: &str, sec: &SecurityConfig) -> bool {
    origin_host(o).is_some_and(|h| if sec.remote { host_is_allowed(h, sec) } else { is_local_host(h) })
}

/// The origins the app's own window has (Tauri on Windows serves the page from `http://tauri.localhost`, `https://` when
/// configured so, `tauri://localhost` on other systems). Not any other localhost port.
fn allowed_management_origin(o: &str) -> bool {
    matches!(o, "http://tauri.localhost" | "https://tauri.localhost" | "tauri://localhost")
}

/// True when the browser's `Origin` is exactly the authority the request was sent to (`Origin: http://<Host>`), which is
/// what the gateway's own `/admin` page sends. Another site cannot make a browser say that.
fn same_origin(o: &str, host_header: &str) -> bool {
    let Some(authority) = origin_host(o) else { return false };
    let a = authority.trim_end_matches('/').to_ascii_lowercase();
    let h = host_header.trim().to_ascii_lowercase();
    if a == h {
        return true;
    }
    // A default port is left out by one side only: `http://host` and `Host: host:80` are the same origin.
    let port = if o.starts_with("https://") { "443" } else { "80" };
    a == format!("{h}:{port}") || h == format!("{a}:{port}")
}

/// A request that is not a pure read. (`HEAD` and `OPTIONS` do not reach a route that changes anything.)
fn changes_state(m: &Method) -> bool {
    !matches!(*m, Method::GET | Method::HEAD | Method::OPTIONS)
}

fn json_response(status: u16, body: Value, g: &mut LogGuard) -> Response {
    g.entry.status = status;
    g.done = true;
    let mut r = Response::new(Body::from(body.to_string()));
    *r.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    r
}

/// An OpenAI-style error: `{"error": {"message", "type", "code", "params"}}`. `message` is English, for logs and API
/// clients; `code` is the stable snake_case code and `params` its named parameters (`plinth_core::msg`), which is what
/// the Plinth window words in the user's language.
fn openai_error(status: u16, c: Coded, message: &str, kind: &str, g: &mut LogGuard) -> Response {
    g.entry.error = Some(message.to_string());
    json_response(status, json!({"error": {"message": message, "type": kind, "code": c.code.as_str(), "params": c.params}}), g)
}

/// `Retry-After` on a refusal that passes by itself (a model that is loading, a request that is in flight), so a client
/// knows when to ask again instead of retrying in a tight loop.
fn retry_after(r: &mut Response, secs: Option<u64>) {
    if let Some(s) = secs {
        if let Ok(v) = HeaderValue::from_str(&s.to_string()) {
            r.headers_mut().insert(header::RETRY_AFTER, v);
        }
    }
}

fn anthropic_error(status: u16, c: Coded, message: &str, g: &mut LogGuard) -> Response {
    g.entry.error = Some(message.to_string());
    json_response(status, anthropic::error_body(status, message, &c), g)
}

fn stream_response(status: StatusCode, content_type: HeaderValue, stream: ByteStream, mut g: LogGuard) -> Response {
    stream_response_permit(status, content_type, stream, g, None)
}

/// [`stream_response`] carrying the instance's queue permit (see [`Guarded`]): the slot is
/// released when the stream ends or is dropped, never before.
fn stream_response_permit(status: StatusCode, content_type: HeaderValue, stream: ByteStream, mut g: LogGuard, permit: Option<QueuePermit>) -> Response {
    g.entry.status = status.as_u16();
    let mut r = Response::new(Body::from_stream(Guarded { inner: stream, guard: Some(g), _permit: permit }));
    *r.status_mut() = status;
    r.headers_mut().insert(header::CONTENT_TYPE, content_type);
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    r
}

async fn handle(State(st): State<Arc<GwState>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, req: Request<Body>) -> Response {
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let query = req.uri().query().map(|q| format!("?{q}")).unwrap_or_default();
    let mut g = LogGuard::new(&st, &method, &path, peer.ip());
    let sec = st.security.read().unwrap().clone();
    // a remote-access change that could not be kept: other devices get nothing, not even a key check
    if st.refuse_remote.load(Ordering::SeqCst) && !peer.ip().to_canonical().is_loopback() {
        g.entry.auth = Some("denied");
        return openai_error(403, Coded::new(Code::RemoteDisabled), "this address may not use the Plinth gateway", "remote_disabled", &mut g);
    }

    let headers = req.headers().clone();
    // how this request was admitted: the rights it carries come from this, not from a global switch
    let mut admitted: Option<security::Auth> = None;
    // The Host check protects the gateway from DNS rebinding. A device on the network legitimately says
    // Host: <this PC's address or name>.
    let from_this_pc = peer.ip().to_canonical().is_loopback();
    // who is asking, for the app's Settings and the /admin page
    st.note_client(peer.ip().to_canonical(), !from_this_pc, &path);
    let host_header = headers.get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or("").to_string();
    let host_ok = host_is_allowed(&host_header, &sec);
    if from_this_pc && !host_ok && (!sec.remote || sec.loopback_exempt) {
        return openai_error(403, Coded::new(Code::LocalOnly), "requests must use a local address (127.0.0.1 or localhost)", "forbidden", &mut g);
    }
    // LAN mode: a state-changing request from another device must name this PC, not whatever domain a rebinding page
    // uses. Without this, a name that resolves to the LAN address would be a same-origin page to the browser.
    if !from_this_pc && sec.remote && changes_state(&method) && !host_ok {
        g.entry.auth = Some("denied");
        return openai_error(403, Coded::new(Code::LocalOnly), "requests that change something must use this PC's address as Host", "forbidden", &mut g);
    }
    // The page itself: served without a key (in key mode it asks for one), same reachability rule as the API.
    if method == Method::GET && chat::asset(&path).is_some()
        || path == "/chat/session" || headers.contains_key("x-plinth-chat")
    {
        if !host_ok || !from_this_pc && (!sec.remote || !security::is_private_lan(peer.ip())) {
            return json_response(403, json!({}), &mut g);
        }
        return chat::handle(&st, g, req, peer.ip(), &host_header, sec).await;
    }
    if admin::is_asset(&method, &path) {
        if !from_this_pc && (!sec.remote || !security::is_private_lan(peer.ip())) {
            g.entry.auth = Some("denied");
            return openai_error(403, Coded::new(Code::RemoteDisabled), "this address may not use the Plinth gateway", "remote_disabled", &mut g);
        }
        if !host_ok {
            g.entry.auth = Some("denied");
            return openai_error(403, Coded::new(Code::LocalOnly), "requests must use a local address (127.0.0.1, localhost, or this PC's LAN address)", "forbidden", &mut g);
        }
        g.entry.status = 200;
        g.done = true;
        return admin::serve(&path);
    }
    let origin = headers.get(header::ORIGIN).and_then(|o| o.to_str().ok()).map(String::from);
    let class = security::classify(&path);
    // A same-origin request from the gateway's own /admin page: the Origin names exactly the Host it was sent to.
    let from_admin_page = origin.as_deref().is_some_and(|o| same_origin(o, &host_header)) && host_ok && class == RouteClass::Management;
    if let Some(o) = &origin {
        // Inference routes accept any page of this PC (a chat web UI on its own localhost port) and, in LAN mode, a page
        // served from this PC's LAN address. The management API changes things: the app's own page plus its /admin page.
        let ok = if from_admin_page {
            true
        } else if class == RouteClass::Management {
            allowed_management_origin(o)
        } else {
            allowed_origin(o, &sec)
        };
        if !ok {
            return openai_error(403, Coded::new(Code::OriginNotAllowed), "this page is not allowed to use the local Plinth API", "forbidden", &mut g);
        }
    }

    // The challenge of a program on this PC that wants to change something (see `plinth_runtime::local_peer`). It carries no
    // credentials and is answered before any key check, so no key is ever sent to a listener that has not proved itself.
    if method == Method::GET && path == plinth_runtime::local_peer::CHALLENGE_PATH && from_this_pc {
        let Some(token) = st.local_token.read().unwrap().clone() else {
            g.entry.auth = Some("denied");
            return openai_error(503, Coded::new(Code::NotImplementedHere).with("what", "changing anything through the management API (this program has no local management token)"), "changing anything through the management API is not available: this program has no local management token", "not_implemented", &mut g);
        };
        let nonce = req.uri().query().and_then(|q| q.split('&').find_map(|kv| kv.strip_prefix("c=")));
        return match nonce.and_then(|c| st.challenges.issue(&token, c, Instant::now())) {
            Some(i) => json_response(200, json!({ "server_nonce": i.server_nonce, "server_proof": i.server_proof, "expires_in": i.expires_in_secs }), &mut g),
            None => openai_error(400, Coded::new(Code::InvalidRequest).with("detail", "c must be 32 random bytes, base64url"), "c must be 32 random bytes, base64url", "invalid_request", &mut g),
        };
    }

    // body size, before anything is read
    let declared = headers.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok());
    let limit = if class == RouteClass::Management { MAX_MANAGEMENT_BODY } else { sec.max_body_bytes };
    if declared.is_some_and(|n| n > limit as u64) {
        return openai_error(413, Coded::new(Code::RequestTooLarge), "the request is too large", "request_too_large", &mut g);
    }
    let mut body = req.into_body();

    // The admin page's own login (0.1.8): the management key becomes a server-side session cookie, so the browser never
    // keeps a key. These three routes are answered before the key rules (they are how a browser gets past them).
    if class == RouteClass::Management && path.starts_with("/plinth/v1/admin/") {
        let sub = path.trim_start_matches("/plinth/v1/admin/").trim_end_matches('/');
        if matches!(sub, "login" | "logout" | "session") && matches!(method, Method::GET | Method::POST) {
            g.entry.auth = Some("admin_session");
            return admin_auth_route(&st, g, &method, sub, &headers, &host_header, origin.as_deref(), from_this_pc, body, limit).await;
        }
    }
    // A valid session cookie from `/admin` (checked here, used by the access decision below: on a management route it
    // stands in for the key, so the page's own reads are never counted as wrong keys).
    let active_session = st.sessions.check(session::cookie(&headers, session::COOKIE), Instant::now());

    // A request from this PC that proves it knows the Windows user's local management token (header `x-plinth-local-proof`,
    // answered from a challenge, single use, bound to method, path, query and body) needs no key, whatever the remote settings
    // are: the built-in clients (the command line and the app) never send a key to a local address, so a program in between
    // cannot read one. It is checked before any key rule. A proof that does not hold is refused, not passed on to the key rules.
    // Other devices cannot use it; they have their keys.
    let host_is_local = headers.get(header::HOST).and_then(|h| h.to_str().ok()).map(is_local_host).unwrap_or(false);
    if method != Method::OPTIONS && from_this_pc && host_is_local {
        if let Some(proof) = headers.get(plinth_runtime::local_peer::PROOF_HEADER).and_then(|v| v.to_str().ok()) {
            let Some(token) = st.local_token.read().unwrap().clone() else {
                g.entry.auth = Some("denied");
                return openai_error(503, Coded::new(Code::NotImplementedHere).with("what", "proofs of the local management token (this program has no local management token)"), "this program has no local management token", "not_implemented", &mut g);
            };
            // the proof covers the body, so it is read here and handed on
            let bytes = match axum::body::to_bytes(body, limit).await {
                Ok(b) => b,
                Err(_) => return openai_error(413, Coded::new(Code::RequestTooLarge), "the request is too large", "request_too_large", &mut g),
            };
            g.desktop_chat = match st.challenges.check_bound(&token, Some(proof), method.as_str(), &format!("{path}{query}"), &bytes, Instant::now()) {
                Ok(ctx) => ctx,
                Err(why) => {
                    g.entry.auth = Some("failed");
                    return openai_error(401, Coded::new(Code::LocalTokenRequired), &format!("this request needs proof that it comes from the Windows user who runs Plinth ({}); use the Plinth app or the plinth command of that user", why.reason()), "unauthorized", &mut g);
                }
            };
            if g.desktop_chat.is_some() && (method != Method::POST || path != "/v1/chat/completions") {
                return changed_chat(&mut g);
            }
            body = Body::from(bytes);
            g.entry.auth = Some(security::Auth::LocalProof.as_str());
            admitted = Some(security::Auth::LocalProof);
        }
    }

    // access control (a CORS preflight carries no credentials and gets no data)
    if method != Method::OPTIONS && admitted.is_none() {
        let decision = security::decide(&sec, &st.limiter, peer.ip(), class, &headers, Instant::now(), active_session.is_some());
        match decision {
            Decision::Allow(a) if !a.is_management() && active_session.is_some() && class == RouteClass::Management => {
                // A logged-in `/admin` page is a management admission: the key was proved at login and is not in the browser
                // any more. The session's CSRF token is required below for anything that changes something.
                g.entry.auth = Some(security::Auth::AdminSession.as_str());
                admitted = Some(security::Auth::AdminSession);
            }
            Decision::Unauthorized if active_session.is_some() && class == RouteClass::Management => {
                // A wrong key beside a live session cookie (`decide` counted it like any other): the session still admits
                // the read, and the CSRF token is required below for anything that changes something.
                g.entry.auth = Some(security::Auth::AdminSession.as_str());
                admitted = Some(security::Auth::AdminSession);
            }
            Decision::Allow(a) => {
                g.entry.auth = Some(a.as_str());
                admitted = Some(a);
            }
            Decision::Forbidden(code) => {
                g.entry.auth = Some("denied");
                let msg = match code {
                    "management_remote_disabled" => "the management API can only be used from this PC; remote management is switched off",
                    _ => "this address may not use the Plinth gateway",
                };
                let c = Coded::new(if code == "management_remote_disabled" { Code::ManagementRemoteDisabled } else { Code::RemoteDisabled });
                return openai_error(403, c, msg, code, &mut g);
            }
            Decision::Unauthorized if active_session.is_some() && class == RouteClass::Management => {
                // A logged-in `/admin` page is a management admission: the key was proved at login and is not in the browser
                // any more. The session's CSRF token is required below for anything that changes something.
                g.entry.auth = Some(security::Auth::AdminSession.as_str());
                admitted = Some(security::Auth::AdminSession);
            }
            Decision::Unauthorized => {
                g.entry.auth = Some("failed");
                // the other class's key gets a message that says so (issue #121); everything else keeps the generic one
                let msg = security::wrong_key_role(&sec, class, &headers)
                    .map_or("missing or invalid access key; send it as 'Authorization: Bearer <key>' (or the 'x-api-key' header)", security::WrongKeyRole::message);
                let mut r = openai_error(401, Coded::new(Code::KeyRequired), msg, "unauthorized", &mut g);
                r.headers_mut().insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer realm=\"plinth\""));
                return r;
            }
            Decision::RateLimited(wait) => {
                g.entry.auth = Some("rate_limited");
                let mut r = openai_error(429, Coded::new(Code::TooManyAttempts), "too many failed attempts from this address; try again later", "rate_limited", &mut g);
                if let Ok(v) = HeaderValue::from_str(&wait.to_string()) {
                    r.headers_mut().insert(header::RETRY_AFTER, v);
                }
                return r;
            }
        }
    }
    // The CSRF token of a logged-in `/admin` page: every request that changes something must carry the token the login
    // answer handed out. A page on another site cannot read that token, so the cookie alone drives nothing (the `Origin`
    // check above also refuses such a page; this is the lock that holds when a browser sends no `Origin`).
    if changes_state(&method) && admitted == Some(security::Auth::AdminSession) {
        let presented = headers.get(session::CSRF_HEADER).and_then(|v| v.to_str().ok());
        let ok = active_session.as_ref().is_some_and(|s| presented.is_some_and(|p| session::constant_eq(p.trim(), &s.csrf)));
        if !ok {
            g.entry.auth = Some("csrf_refused");
            return openai_error(403, Coded::new(Code::OriginNotAllowed), "this request changes something and needs the page's CSRF token (send it as x-plinth-csrf)", "forbidden", &mut g);
        }
    }
    // Anything that changes something through the management API needs the proof above from this PC too (any program on
    // the PC can reach 127.0.0.1, only this user's programs can read the token); a key is not a substitute. Another device
    // uses the management key (checked above) and needs no proof. Reading status stays open on this PC.
    if method != Method::OPTIONS
        && class == RouteClass::Management
        && from_this_pc
        && changes_state(&method)
        && admitted != Some(security::Auth::LocalProof)
        && admitted != Some(security::Auth::AdminSession)
        && !(from_admin_page && (admitted.is_some_and(|a| a.is_management()) || sec.lan_without_key() || sec.loopback_exempt))
    {
        if st.local_token.read().unwrap().is_none() {
            g.entry.auth = Some("denied");
            return openai_error(503, Coded::new(Code::NotImplementedHere).with("what", "changing anything through the management API (this program has no local management token)"), "changing anything through the management API is not available: this program has no local management token", "not_implemented", &mut g);
        }
        g.entry.auth = Some("failed");
        return openai_error(401, Coded::new(Code::LocalTokenRequired), &format!("this request changes something and needs proof that it comes from the Windows user who runs Plinth ({}); use the Plinth app or the plinth command of that user", plinth_runtime::local_peer::Reject::Missing.reason()), "unauthorized", &mut g);
    }
    // A same-origin request from `/admin` that changed something: the log says how it was admitted.
    if from_admin_page && changes_state(&method) && admitted.is_none_or(|a| !a.is_management()) {
        admitted = Some(security::Auth::AdminPage);
        g.entry.auth = Some(security::Auth::AdminPage.as_str());
    }

    let mut resp = route(&st, g, method, &path, &query, &headers, body, limit, admitted, from_this_pc).await;
    if let Some(o) = origin {
        let h = resp.headers_mut();
        if let Ok(v) = HeaderValue::from_str(&o) {
            h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, v);
            h.insert(header::VARY, HeaderValue::from_static("Origin"));
        }
    }
    resp
}

/// The `/admin` page's session routes: `GET admin/session`, `POST admin/login`, `POST admin/logout`.
///
/// They are answered before the key rules (they are how a browser gets past them) but after the `Host` and `Origin`
/// checks, so only a page served by this gateway can log in. A `POST` must be same-origin: a browser sends its real
/// `Origin`, so another site cannot make the browser of a logged-out user try keys. A wrong key is counted per address,
/// and a correct one starts the count over. The key itself is never stored, echoed or logged; the audit line says only
/// that a login happened and whether it worked.
#[allow(clippy::too_many_arguments)]
async fn admin_auth_route(
    st: &Arc<GwState>,
    mut g: LogGuard,
    method: &Method,
    sub: &str,
    headers: &HeaderMap,
    host_header: &str,
    origin: Option<&str>,
    from_this_pc: bool,
    body: Body,
    limit: usize,
) -> Response {
    let sec = st.security.read().unwrap().clone();
    let now = Instant::now();
    let peer = g.entry.client.unwrap_or(IpAddr::from([127, 0, 0, 1]));
    let secure = session::is_https(headers, from_this_pc);
    let same_orig = origin.is_some_and(|o| same_origin(o, host_header));
    let no_store = |mut r: Response, cookie: Option<HeaderValue>| {
        r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        if let Some(c) = cookie {
            r.headers_mut().insert(header::SET_COOKIE, c);
        }
        r
    };
    match (method.as_str(), sub) {
        ("GET", "session") => {
            st.sessions.sweep(now);
            let active = st.sessions.check(session::cookie(headers, session::COOKIE), now);
            let (idle, life) = st.sessions.timings();
            let remaining = active.as_ref().map(|a| {
                let idle_left = idle.saturating_sub(a.age);
                let life_left = life.saturating_sub(a.age);
                idle_left.min(life_left).as_secs()
            });
            let r = json_response(
                200,
                json!({
                    "authenticated": active.is_some(),
                    "method": if active.is_some() { "session" } else { "none" },
                    // The token the page sends back with every request that changes something. It is in this body (and
                    // nowhere else): another site cannot read this answer, and the cookie is SameSite=Strict.
                    "csrf_token": active.as_ref().map(|a| a.csrf.clone()),
                    "expires_in": remaining.unwrap_or(0),
                    "idle_timeout_secs": idle.as_secs(),
                    "max_lifetime_secs": life.as_secs(),
                    // What the page needs to word the login form, never the keys themselves.
                    "login_available": sec.management_key.is_some() || sec.access_key.is_some(),
                    "key_required": sec.remote && sec.lan_require_key,
                    // The management reads (status, net, models, audit) that this very request may make with no key and
                    // no session, from the same rule as the access decision above. One Boolean: it names no switch, and
                    // it grants no right to change anything. The page uses it so the local read-only panel loads before a
                    // sign-in where those reads are free (the loopback exemption), and sends nothing where they would be
                    // refused and counted as wrong keys.
                    "read_without_session": sec.reads_without_credentials(peer),
                    "no_key_lan": sec.lan_without_key(),
                    "management_key_set": sec.management_key.is_some(),
                    "management_from_here": from_this_pc,
                    "management_remote": sec.remote && sec.management_remote,
                    "sessions": st.sessions.len(),
                }),
                &mut g,
            );
            no_store(r, None)
        }
        ("POST", "login") => {
            if !same_orig {
                g.entry.auth = Some("denied");
                return openai_error(403, Coded::new(Code::OriginNotAllowed), "the admin page must log in from its own address (send its Origin)", "forbidden", &mut g);
            }
            if let Some(wait) = st.login.blocked(peer, now) {
                g.entry.auth = Some("rate_limited");
                let mut r = openai_error(429, Coded::new(Code::TooManyAttempts), "too many wrong management keys from this address; try again later", "rate_limited", &mut g);
                if let Ok(v) = HeaderValue::from_str(&wait.to_string()) {
                    r.headers_mut().insert(header::RETRY_AFTER, v);
                }
                return r;
            }
            let bytes = match axum::body::to_bytes(body, limit).await {
                Ok(b) => b,
                Err(_) => return openai_error(413, Coded::new(Code::RequestTooLarge), "the request is too large", "request_too_large", &mut g),
            };
            #[derive(serde::Deserialize)]
            struct Ask {
                #[serde(default)]
                key: String,
            }
            let ask: Ask = match serde_json::from_slice(&bytes) {
                Ok(a) => a,
                Err(e) => return openai_error(400, Coded::new(Code::InvalidJson).with("detail", e.to_string()), &format!("the request body is not valid JSON: {e}"), "invalid_request", &mut g),
            };
            // The management key opens the page; a gateway that only ever had an access key accepts that one too, so the
            // page works without the person generating a second secret.
            let expected = sec.management_key.clone().or_else(|| sec.access_key.clone());
            let Some(expected) = expected else {
                g.entry.auth = Some("denied");
                return openai_error(
                    503,
                    Coded::new(Code::KeyRequired),
                    "this gateway has no management key yet, so there is nothing to log in with; generate one in the Plinth app (Settings, network)",
                    "not_implemented",
                    &mut g,
                );
            };
            if !security::keys_equal(ask.key.trim(), &expected) {
                let locked = st.login.record_failure(peer, now);
                st.audit.record(session::Entry { action: "login", model: None, remote: Some(peer), actor: "none", ok: false, detail: Some("wrong_key") });
                let mut r = openai_error(401, Coded::new(Code::KeyRequired), "that is not the management key", "unauthorized", &mut g);
                if let Some(wait) = locked {
                    if let Ok(v) = HeaderValue::from_str(&wait.to_string()) {
                        r.headers_mut().insert(header::RETRY_AFTER, v);
                    }
                }
                return r;
            }
            // A rotation may have finished while the login body was being read. Keep
            // the read lock through session creation so a stale login cannot outlive it.
            let current = st.security.read().unwrap();
            if keys_changed(&sec, &current) {
                return openai_error(401, Coded::new(Code::KeyRequired), "the key changed during login", "unauthorized", &mut g);
            }
            st.login.clear(peer);
            let Some((id, csrf)) = st.sessions.create(peer, now) else {
                g.entry.auth = Some("denied");
                return openai_error(503, Coded::new(Code::InternalError), "the system random number generator failed, so no session could be made", "internal_error", &mut g);
            };
            drop(current);
            st.audit.record(session::Entry { action: "login", model: None, remote: Some(peer), actor: "session", ok: true, detail: None });
            let (idle, life) = st.sessions.timings();
            let r = json_response(
                200,
                json!({
                    "authenticated": true,
                    "method": "session",
                    "csrf_token": csrf,
                    "expires_in": idle.as_secs().min(life.as_secs()),
                    "idle_timeout_secs": idle.as_secs(),
                    "max_lifetime_secs": life.as_secs(),
                }),
                &mut g,
            );
            no_store(r, Some(session::cookie_header(&id, idle, secure)))
        }
        ("POST", "logout") => {
            if !same_orig {
                g.entry.auth = Some("denied");
                return openai_error(403, Coded::new(Code::OriginNotAllowed), "the admin page must log out from its own address (send its Origin)", "forbidden", &mut g);
            }
            let removed = session::cookie(headers, session::COOKIE).is_some_and(|id| st.sessions.remove(id));
            st.audit.record(session::Entry { action: "logout", model: None, remote: Some(peer), actor: if removed { "session" } else { "none" }, ok: true, detail: None });
            let r = json_response(200, json!({ "authenticated": false }), &mut g);
            no_store(r, Some(session::clear_cookie(secure)))
        }
        _ => openai_error(404, Coded::new(Code::RouteNotFound).with("method", method.as_str()), "that admin route does not exist", "not_found", &mut g),
    }
}

#[allow(clippy::too_many_arguments)]
async fn route(
    st: &Arc<GwState>,
    mut g: LogGuard,
    method: Method,
    path: &str,
    query: &str,
    headers: &HeaderMap,
    body: Body,
    max_body: usize,
    admitted: Option<security::Auth>,
    from_this_pc: bool,
) -> Response {
    if method == Method::OPTIONS {
        g.entry.status = 204;
        g.done = true;
        let mut r = Response::new(Body::empty());
        *r.status_mut() = StatusCode::NO_CONTENT;
        let h = r.headers_mut();
        h.insert(header::ACCESS_CONTROL_ALLOW_METHODS, HeaderValue::from_static("GET, POST, OPTIONS"));
        let req_headers = headers
            .get(header::ACCESS_CONTROL_REQUEST_HEADERS)
            .cloned()
            .unwrap_or_else(|| HeaderValue::from_static("content-type, authorization, x-api-key, anthropic-version"));
        h.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, req_headers);
        h.insert(header::ACCESS_CONTROL_MAX_AGE, HeaderValue::from_static("600"));
        return r;
    }
    if security::classify(path) == RouteClass::Management {
        return management(st, g, &method, path, query, body, max_body, admitted, from_this_pc).await;
    }
    // Explicit audio hosts share the inference guards above, independently of text routing.
    if method == Method::POST && matches!(path, "/v1/audio/transcriptions" | "/v1/audio/speech") {
        let audio = st.audio.read().unwrap().route(path);
        if let Some(route) = audio {
            return audio::forward(route, g, path, headers, body, max_body).await;
        }
    }
    // Multi-backend mode (docs/instances-v1.md section 4): everything below `/i/<alias>/...`
    // or `/v1/...` is routed through the registry. Without a registry the 0.1.7 single-backend
    // path below runs unchanged.
    let registry = { st.registry.read().unwrap().clone() };
    if let Some(reg) = &registry {
        return route_instances(st, reg.clone(), g, method, path, query, headers, body, max_body, admitted).await;
    }
    if g.desktop_chat.is_some() {
        return changed_chat(&mut g);
    }
    let (mut backend, discovered) = {
        let backend = st.backend.read().unwrap();
        (backend.clone(), st.discovered.read().unwrap().clone())
    };
    g.entry.backend_port = backend.as_ref().map(|b| b.port);
    let mg = st.management.read().unwrap().clone();

    match (method.as_str(), path) {
        ("GET", "/health") | ("GET", "/plinth/status") => {
            let sec = st.security.read().unwrap().clone();
            let body = json!({
                "gateway": "ok",
                "uptime_secs": st.started.elapsed().as_secs(),
                "backend": backend,
                "messages_mode": if st.mode.load(Ordering::Relaxed) == MessagesMode::Translate as u8 { "translate" } else { "auto" },
                // Whether a request can turn thinking off for this engine, and whether unasked requests get none
                "thinking": {
                    "per_request": thinking::route_of(backend.as_ref().and_then(|b| b.engine)) == thinking::ThinkingRoute::ChatTemplate,
                    "off_by_default": st.api_thinking_off.load(Ordering::Relaxed),
                },
                "remote": { "enabled": sec.remote, "listen": st.listen.read().unwrap().to_string() },
            });
            return json_response(200, body, &mut g);
        }
        ("GET", "/v1/models") | ("GET", "/v1/models/") => {
            // the running model and the models that may be started by a request, each with a `loaded` flag
            if let Some(mg) = &mg {
                let extra = mg.api_models(g.entry.remote, admitted.is_some_and(|a| a.is_management())).await;
                if !extra.is_empty() {
                    return models_listing(st, g, backend.as_ref(), extra, query.is_empty().then_some(discovered)).await;
                }
            }
            if backend.is_none() {
                return json_response(200, json!({"object": "list", "data": []}), &mut g);
            }
        }
        _ => {}
    }

    let is_post_api = method == Method::POST
        && matches!(path, "/v1/chat/completions" | "/v1/completions" | "/v1/embeddings" | "/v1/messages" | "/v1/responses" | "/v1/rerank");
    let is_get_models = method == Method::GET && matches!(path, "/v1/models" | "/v1/models/");
    if !is_post_api && !is_get_models {
        return openai_error(
            404,
            Coded::new(Code::RouteNotFound).with("method", method.as_str()).with("path", path),
            &format!("{method} {path} is not served by the Plinth gateway"),
            "not_found",
            &mut g,
        );
    }
    let messages = path == "/v1/messages";
    let err = |g: &mut LogGuard, status: u16, c: Coded, msg: &str, kind: &str| -> Response {
        if messages {
            anthropic_error(status, c, msg, g)
        } else {
            openai_error(status, c, msg, kind, g)
        }
    };
    if is_post_api {
        g.start_recording(Inference::Text, 0, backend.as_ref());
    }
    // The body is read before the model is looked for: the `model` field may name a model to start.
    let bytes = if is_post_api {
        match axum::body::to_bytes(body, max_body).await {
            Ok(b) => b,
            Err(_) => return err(&mut g, 413, Coded::new(Code::RequestTooLarge), "the request is too large", "request_too_large"),
        }
    } else {
        Bytes::new()
    };
    let parsed: Option<Value> = if is_post_api { serde_json::from_slice(&bytes).ok() } else { None };
    if let Some(v) = &parsed {
        g.entry.stream = v.get("stream").and_then(Value::as_bool).unwrap_or(false);
        g.entry.model = v.get("model").and_then(Value::as_str).map(String::from);
        g.entry.prompt_chars = usage::prompt_chars(v) as u64;
        g.describe_live(g.entry.stream, g.entry.prompt_chars);
    }

    if g.entry.auth == Some("chat_session") && backend.as_ref().map(|b| &b.alias) != g.entry.model.as_ref() {
        return no_model_running(&mut g);
    }
    // Reranking has no generic launch mode. Never silently switch or substitute the active model.
    if path == "/v1/rerank" {
        // Reading the request body may have spanned a detach or same-port replacement.
        if st.backend.read().unwrap().is_none() || !Arc::ptr_eq(&discovered, &st.discovered.read().unwrap()) {
            return no_model_running(&mut g);
        }
        if let (Some(b), Some(id)) = (&backend, g.entry.model.as_deref().map(str::trim)) {
            if !id.is_empty() && !id.eq_ignore_ascii_case(&b.alias) && !discovered.lock().unwrap().ids.iter().any(|known| known == id) {
                return unknown_rerank_model(id.to_owned(), vec![b.alias.clone()], &mut g);
            }
        }
    }
    // Auto-load: the request names a model that is not the running one and that is allowed to start on request.
    if let (true, Some(mg), Some(name)) = (is_post_api && path != "/v1/rerank", &mg, g.entry.model.clone()) {
        if backend.as_ref().is_none_or(|b| b.alias != name) {
            let ask = crate::autoload::AutoLoadAsk {
                model: name,
                remote: g.entry.remote,
                management_auth: admitted.is_some_and(|a| a.is_management()),
                embeddings: path == "/v1/embeddings",
                // This request is already counted (`start_recording` above); only other text requests can be
                // interrupted by switching away from the running model (issue #240).
                others_in_flight: st.activity.lock().unwrap().text_in_flight.saturating_sub(1),
            };
            match mg.auto_load(ask).await {
                crate::autoload::AutoLoadAnswer::NotApplicable => {}
                crate::autoload::AutoLoadAnswer::Ready => {
                    backend = st.backend.read().unwrap().clone();
                    g.entry.backend_port = backend.as_ref().map(|b| b.port);
                    g.entry.alias = backend.as_ref().map(|b| b.alias.clone());
                    g.entry.engine = backend.as_ref().and_then(|b| b.engine);
                }
                crate::autoload::AutoLoadAnswer::Refused(e) => {
                    let mut r = err(&mut g, e.status, e.coded(), &e.message, &e.code);
                    retry_after(&mut r, e.retry_after());
                    return r;
                }
            }
        }
    }
    // A model is being loaded for a request (an auto-load, or the switch above): every request that names another model
    // gets the readable refusal with a retry time instead of being handed to the model that is about to be stopped (issue
    // #240). The request whose load is pending waits in the auto-load block above, so it never reaches this.
    if is_post_api {
        if let Some(loading) = mg.as_ref().and_then(|m| m.request_load_in_progress()) {
            if g.entry.model.as_deref() != Some(loading.as_str()) {
                let c = Coded::new(Code::AnotherModelLoading).with("model", loading.clone());
                let msg = format!("{loading} is being loaded; wait for it to finish.");
                let mut r = err(&mut g, 409, c, &msg, "another_model_loading");
                retry_after(&mut r, Some(crate::autoload::RETRY_AFTER_SECS));
                return r;
            }
        }
    }
    let Some(backend) = backend else {
        return err(&mut g, 503, Coded::new(Code::NoModelRunning), "No model is running yet. Start one in Plinth, then try again.", "no_model_running");
    };

    if messages {
        let translate = st.mode.load(Ordering::Relaxed) == MessagesMode::Translate as u8 || !backend.native_messages;
        if translate {
            let Some(v) = parsed.clone() else {
                return anthropic_error(400, Coded::new(Code::InvalidJson).with("detail", ""), "the request body is not valid JSON", &mut g);
            };
            return translated_messages(st, g, &backend, v, st.api_thinking_off.load(Ordering::Relaxed)).await;
        }
    }
    // A request may ask for no thinking (issue #104 item 3): the switch is written into the body the engine reads, in
    // the field that engine's server knows (see [`crate::thinking`]). An unasked request is forwarded byte for byte.
    let body = if matches!(path, "/v1/chat/completions" | "/v1/messages") {
        rewrite_thinking(parsed.as_ref(), bytes, backend.engine, st.api_thinking_off.load(Ordering::Relaxed))
    } else {
        bytes
    };
    proxy(st, g, &backend, &method, &format!("{path}{query}"), headers, body, messages, discovered).await
}

#[allow(clippy::too_many_arguments)]
/// `GET /v1/models` when models may start on request: what the engine lists (marked loaded) and the models that are
/// allowed to auto-load but not loaded yet.
async fn models_listing(
    st: &Arc<GwState>,
    mut g: LogGuard,
    backend: Option<&ActiveBackend>,
    extra: Vec<crate::autoload::ApiModel>,
    discovered: Option<Arc<Mutex<DiscoveredModels>>>,
) -> Response {
    let mut data: Vec<Value> = Vec::new();
    if let Some(b) = backend {
        let url = format!("http://127.0.0.1:{}/v1/models", b.port);
        if let Ok(r) = st.http.get(&url).timeout(Duration::from_secs(5)).send().await {
            let direct = direct_model_listing(&Method::GET, "/v1/models", &url, &r);
            if let Ok(bytes) = r.bytes().await {
                let list = serde_json::from_slice::<Value>(&bytes).ok();
                // Observe the original response before adding catalog entries or marking rows loaded.
                if let Some(state) = discovered.filter(|_| direct) {
                    record_models(&state, g.entry.id, list.as_ref().filter(|_| bytes.len() <= MODEL_LIST_LIMIT));
                }
                if let Some(rows) = list.as_ref().and_then(|v| v["data"].as_array()) {
                    data = rows.clone();
                }
            }
        }
        if data.is_empty() {
            data.push(json!({"id": b.alias, "object": "model", "owned_by": "plinth"}));
        }
        for m in data.iter_mut() {
            if let Some(o) = m.as_object_mut() {
                o.insert("loaded".into(), json!(true));
            }
        }
    }
    let have: Vec<String> = data.iter().filter_map(|m| m.get("id").and_then(Value::as_str).map(String::from)).collect();
    for m in extra.into_iter().filter(|m| !m.loaded && !have.contains(&m.id)) {
        data.push(json!({"id": m.id, "object": "model", "owned_by": "plinth", "loaded": false, "auto_load": true, "model": m.model}));
    }
    json_response(200, json!({"object": "list", "data": data}), &mut g)
}

// ---------------------------------------------------------------------------------------------
// Multi-backend routing (docs/instances-v1.md sections 3, 4, 5)
// ---------------------------------------------------------------------------------------------

/// Parses `/i/<alias>/...`: the alias segment after `/i/`, and the remainder the backend sees
/// (`/i/coder/v1/chat/completions` → (`coder`, `/v1/chat/completions`); `/i/coder/health` →
/// (`coder`, `/health`)). `None` for any other path. The alias is matched exactly like the
/// routing key (case-insensitive, trimmed) by the caller.
fn instance_path(path: &str) -> Option<(&str, &str)> {
    let rest = path.strip_prefix("/i/")?;
    let (alias, tail) = rest.split_once('/')?;
    if alias.is_empty() {
        return None;
    }
    Some((alias, tail))
}

/// One instance as `/health`, `/plinth/status` and `/i/<alias>/health` show it (section 4.5):
/// the definition's identity, the runner's live state and the queue counters. One shape, three
/// places, so the three cannot describe the same instance differently.
fn instance_status_json(i: &RegistryInstance) -> Value {
    json!({
        "alias": i.definition.alias,
        "state": i.view.state.as_str(),
        "port": i.view.port,
        "model_alias": i.definition.model_alias,
        "engine": i.definition.engine.id.as_str(),
        "queue": i.queue,
    })
}

/// The admitted target of one multi-backend request: the alias, its backend port while it runs,
/// whether its engine answers `/v1/messages` itself (section 4.3: a field of the instance, so
/// two instances may differ), and its engine for the thinking rewrite.
struct InstanceTarget {
    alias: String,
    port: u16,
    native_messages: bool,
    engine: Option<EngineId>,
}

/// Answers one request through the registry. Routing order (section 4.1): the `/i/<alias>/`
/// path wins (row 1, `model` ignored) → `model` matches an id (row 2) → empty `model` to
/// `default` or the sole instance (row 3) → explicit unknown with exactly one instance is
/// compatibility mode (row 4, logged `compat`) → with two or more instances the honest 404
/// listing every known id (rows 5–6; an explicit name never falls back to `default`) → no
/// instance at all keeps the existing 503 `no_model_running` (row 7). One map snapshot serves
/// `/v1/models` and the routing decision of this request together.
#[allow(clippy::too_many_arguments)]
async fn route_instances(
    st: &Arc<GwState>,
    reg: InstanceRegistry,
    mut g: LogGuard,
    method: Method,
    path: &str,
    query: &str,
    headers: &HeaderMap,
    body: Body,
    max_body: usize,
    admitted: Option<security::Auth>,
) -> Response {
    // Section 4.1's visibility guard: an external definition edit is visible before the next
    // request that could use it (a stat-only check when nothing changed).
    reg.refresh().await;
    // One map object for this request's listing and its routing decision, so there is no window
    // in which `/v1/models` advertises an id that routing refuses or the other way round.
    let map = reg.snapshot().await;

    // GET /health (section 4.5): `backend` keeps its exact 0.1.7 shape and keeps meaning "the
    // `default` instance" (absent when `default` is not running), and `instances` joins it. The
    // management status view (`/plinth/status`) gains the same array in `management()` below.
    if method == Method::GET && path == "/health" {
        let sec = st.security.read().unwrap().clone();
        let listed = reg.list().await;
        let default = listed.iter().find(|i| i.definition.alias.eq_ignore_ascii_case("default"));
        let backend = default.and_then(|i| {
            i.view.port.filter(|_| i.view.is_published()).map(|port| ActiveBackend {
                port,
                alias: i.definition.alias.clone(),
                native_messages: cached_native_messages(st, &i.definition.alias, port),
                engine: Some(i.definition.engine.id),
            })
        });
        let body = json!({
            "gateway": "ok",
            "uptime_secs": st.started.elapsed().as_secs(),
            "backend": backend,
            "instances": listed.iter().map(instance_status_json).collect::<Vec<Value>>(),
            "messages_mode": if st.mode.load(Ordering::Relaxed) == MessagesMode::Translate as u8 { "translate" } else { "auto" },
            "thinking": {
                "per_request": thinking::route_of(default.map(|i| i.definition.engine.id)) == thinking::ThinkingRoute::ChatTemplate,
                "off_by_default": st.api_thinking_off.load(Ordering::Relaxed),
            },
            "remote": { "enabled": sec.remote, "listen": st.listen.read().unwrap().to_string() },
        });
        return json_response(200, body, &mut g);
    }

    // Row 1 of section 4.1, answered by the gateway itself: the alias's own health, never
    // forwarded, so it answers for a stopped instance too.
    if method == Method::GET {
        if let Some((alias, "health")) = instance_path(path) {
            return instance_health(&reg, alias, g).await;
        }
    }

    let (path_alias, inner_path): (Option<String>, String) = match instance_path(path) {
        Some((alias, rest)) => (Some(alias.to_string()), format!("/{rest}")),
        None => (None, path.to_string()),
    };

    // `GET /v1/models` (section 4.2), and its path form which is that one instance's own listing
    // (section 3): both generated from the same map this request routes by.
    if method == Method::GET && matches!(inner_path.as_str(), "/v1/models" | "/v1/models/") {
        return match &path_alias {
            Some(alias) => instance_models_for(&map, &reg, alias, g).await,
            None => instances_models_listing(st, &reg, &map, g).await,
        };
    }

    let is_post_api = method == Method::POST
        && matches!(inner_path.as_str(), "/v1/chat/completions" | "/v1/completions" | "/v1/embeddings" | "/v1/messages" | "/v1/responses" | "/v1/rerank");
    if !is_post_api {
        return openai_error(
            404,
            Coded::new(Code::RouteNotFound).with("method", method.as_str()).with("path", path),
            &format!("{method} {path} is not served by the Plinth gateway"),
            "not_found",
            &mut g,
        );
    }
    let messages = inner_path == "/v1/messages";
    let err = |g: &mut LogGuard, status: u16, c: Coded, msg: &str, kind: &str| -> Response {
        if messages {
            anthropic_error(status, c, msg, g)
        } else {
            openai_error(status, c, msg, kind, g)
        }
    };
    g.start_recording(Inference::Text, 0, None);
    let bytes = match axum::body::to_bytes(body, max_body).await {
        Ok(b) => b,
        Err(_) => return err(&mut g, 413, Coded::new(Code::RequestTooLarge), "the request is too large", "request_too_large"),
    };
    let parsed: Option<Value> = serde_json::from_slice(&bytes).ok();
    if let Some(v) = &parsed {
        g.entry.stream = v.get("stream").and_then(Value::as_bool).unwrap_or(false);
        g.entry.model = v.get("model").and_then(Value::as_str).map(String::from);
        g.entry.prompt_chars = usage::prompt_chars(v) as u64;
        g.describe_live(g.entry.stream, g.entry.prompt_chars);
    }

    // Section 4.1's precedence. The path wins outright and the body's `model` is not read for it.
    let (alias, route): (String, &'static str) = match &path_alias {
        Some(pa) => match map.by_alias(pa) {
            Some(e) => (e.alias.clone(), "path"),
            None => {
                return err(&mut g, 404, Coded::new(Code::InstanceUnknown).with("alias", pa.as_str()), &format!("there is no instance called {pa:?}"), "instance_unknown");
            }
        },
        None => match map.route_model(g.entry.model.as_deref()) {
            // Compat would redirect an explicit unknown id to the sole registered instance.
            RouteOutcome::Instance { kind: RouteKind::Compat, .. } if inner_path == "/v1/rerank" => {
                return unknown_rerank_model(g.entry.model.clone().unwrap_or_default(), map.known_ids(), &mut g);
            }
            RouteOutcome::Instance { alias, kind } => (alias, kind.as_str()),
            RouteOutcome::Conflict { id, aliases } => {
                let msg = format!("the name {id:?} is claimed by more than one instance ({}); Plinth refuses to guess which one you mean", aliases.join(", "));
                let c = Coded::new(Code::InstanceAliasConflict).with("alias", id).with("other", aliases.join(", "));
                return err(&mut g, 409, c, &msg, "instance_alias_conflict");
            }
            RouteOutcome::NotFound { id, known } => {
                let list = known.join(", ");
                let msg = if id.is_empty() {
                    format!("no model name was given and there is no default instance; known ids: {list}")
                } else {
                    format!("no instance declares {id:?}; known ids: {list}")
                };
                let c = Coded::new(Code::ModelNotFound)
                    .with("id", id)
                    .with("known", Value::Array(known.into_iter().map(Value::String).collect()));
                return err(&mut g, 404, c, &msg, "model_not_found");
            }
            RouteOutcome::NoInstances => {
                return err(&mut g, 503, Coded::new(Code::NoModelRunning), "No model is running yet. Start one in Plinth, then try again.", "no_model_running");
            }
        },
    };
    if let Some(pin) = &g.desktop_chat {
        if alias != pin.run.alias || g.entry.model.as_ref() != Some(&pin.model) || !pin.current(st).await {
            return changed_chat(&mut g);
        }
    }
    g.entry.alias = Some(alias.clone());
    g.entry.route_kind = Some(route);

    let Some(inst) = reg.get(&alias).await else {
        return err(&mut g, 404, Coded::new(Code::InstanceUnknown).with("alias", alias.as_str()), &format!("there is no instance called {alias:?}"), "instance_unknown");
    };
    g.entry.backend_port = inst.view.port;
    // Section 5.3: a request may start the instance it named, but only when the definition
    // authorises exactly that (`auto_load: allow`; `deny` never starts anything), and — for a
    // request from another device — when the gateway's own switch agrees (`gateway.auto_load_remote`,
    // which a management-authenticated request also satisfies). Nothing else starts an instance,
    // and nothing here ever stops one (section 9, invariant 2).
    let auto_load_ok = is_post_api && inner_path != "/v1/rerank" && g.entry.auth != Some("chat_session")
        && inst.definition.auto_load == AutoLoad::Allow
        && (!g.entry.remote || st.auto_load().remote || admitted.is_some_and(|a| a.is_management()));
    let Some(q) = reg.queue_handle(&alias).await else {
        return err(&mut g, 404, Coded::new(Code::InstanceUnknown).with("alias", alias.as_str()), &format!("there is no instance called {alias:?}"), "instance_unknown");
    };
    let mut pending: Option<QueuePermit> = None;
    let mut view = inst.view.clone();
    if !view.is_published() {
        if g.desktop_chat.is_some() {
            return changed_chat(&mut g);
        }
        // State answers come from the runner's live view, never a stale port (section 3).
        match view.state {
            RunnerState::Stopping => return state_answer(&alias, &view).answer(&mut g, messages),
            RunnerState::Stopped | RunnerState::Failed => {
                if !auto_load_ok {
                    return state_answer(&alias, &view).answer(&mut g, messages);
                }
                // Section 5.3: the first request starts it (one flight per alias, never a second
                // start) and waits up to `gateway.auto_load_wait_secs`; at the timeout the answer
                // is `504 load_timeout` and the start goes on in the background (section 4.4).
                match start_flight(st, &reg, &alias).await {
                    Ok(()) => {}
                    Err(StartWait::Waiting) => return load_timeout_answer(&alias, st.auto_load().wait_secs).answer(&mut g, messages),
                    Err(StartWait::Refused(e)) => {
                        let refusal = NotPublished { status: e.status, code: e.coded(), message: e.message.clone(), kind: e.code.clone(), retry_after: e.retry_after() };
                        return refusal.answer(&mut g, messages);
                    }
                }
                view = match current_view(&reg, &alias).await {
                    Ok(v) => v,
                    Err(r) => return r.answer(&mut g, messages),
                };
                if !view.is_published() {
                    // A start that ended without publishing: its own state, in its own words.
                    return state_answer(&alias, &view).answer(&mut g, messages);
                }
            }
            RunnerState::Starting | RunnerState::Running => {
                // Section 4.4: a request that arrives while the instance is `starting` queues
                // behind that start instead of being answered `instance_starting` at once. It takes
                // a queue place first — so a fifth waiter is still refused with `429 instance_busy`
                // (section 5.1) — and holds it while the publish gate finishes; the queue's own
                // `wait_secs` bounds the whole wait.
                let deadline = Instant::now() + Duration::from_secs(inst.definition.queue.wait_secs.max(1));
                let permit = match q.acquire().await {
                    Ok(p) => p,
                    Err(refusal) => return queue_refusal_answer(&reg, &alias, refusal).await.answer(&mut g, messages),
                };
                let left = deadline.saturating_duration_since(Instant::now());
                if !wait_for_publish(&reg, &alias, left).await {
                    drop(permit);
                    return state_answer(&alias, &view).answer(&mut g, messages);
                }
                view = match current_view(&reg, &alias).await {
                    Ok(v) => v,
                    Err(r) => return r.answer(&mut g, messages),
                };
                if !view.is_published() {
                    drop(permit);
                    return state_answer(&alias, &view).answer(&mut g, messages);
                }
                pending = Some(permit);
            }
        }
    }
    g.entry.backend_port = view.port;
    let port = view.port.expect("a published instance carries its port");
    let engine = Some(inst.definition.engine.id);
    g.entry.engine = engine;
    let native_messages = if messages {
        native_messages_for(st, &alias, port).await
    } else {
        false
    };
    let target = InstanceTarget {
        alias: alias.clone(),
        port,
        native_messages,
        engine,
    };

    // Section 5's per-instance queue: admission is per alias, so a busy `default` never delays
    // `coder`. The permit rides the streamed body to its end (see [`Guarded`]). A request that
    // queued behind a start already holds its place.
    let permit = match pending {
        Some(p) => p,
        None => match q.acquire().await {
            Ok(p) => p,
            Err(refusal) => return queue_refusal_answer(&reg, &alias, refusal).await.answer(&mut g, messages),
        },
    };
    // A stop that landed while this request waited must not be forwarded to a dead port (the
    // queue's wall normally answers that first; this is the belt to its suspenders).
    if let Some(cur) = reg.runner_handle(&alias).await {
        let v = cur.view();
        if !v.is_published() || v.port != Some(port) {
            drop(permit);
            let detail = v.last_exit_line.clone().unwrap_or_default();
            let msg = if detail.is_empty() { format!("instance {alias:?} is not running") } else { format!("instance {alias:?} failed: {detail}") };
            let mut r = err(&mut g, 503, Coded::new(Code::InstanceStopping).with("alias", alias.as_str()), &msg, "instance_stopping");
            retry_after(&mut r, Some(crate::autoload::RETRY_AFTER_SECS));
            return r;
        }
    }

    if messages {
        let translate = st.mode.load(Ordering::Relaxed) == MessagesMode::Translate as u8 || !target.native_messages;
        if translate {
            let Some(v) = parsed.clone() else {
                return anthropic_error(400, Coded::new(Code::InvalidJson).with("detail", ""), "the request body is not valid JSON", &mut g);
            };
            return translated_messages_permit(st, g, &target, v, st.api_thinking_off.load(Ordering::Relaxed), permit).await;
        }
    }
    let fwd_body = if matches!(inner_path.as_str(), "/v1/chat/completions" | "/v1/messages") {
        rewrite_thinking(parsed.as_ref(), bytes, target.engine, st.api_thinking_off.load(Ordering::Relaxed))
    } else {
        bytes
    };
    proxy_instance(st, g, &target, &method, &format!("{inner_path}{query}"), headers, fwd_body, messages, permit).await
}

/// One answer about an instance that has not published a route yet (sections 4.4, 5.2, 5.3),
/// built without a response so the caller keeps the route's own error shape (OpenAI or Anthropic)
/// and can add `Retry-After` where the design asks for it.
struct NotPublished {
    status: u16,
    code: plinth_core::msg::Coded,
    message: String,
    kind: String,
    retry_after: Option<u64>,
}

impl NotPublished {
    fn answer(self, g: &mut LogGuard, messages: bool) -> Response {
        let mut r = if messages {
            anthropic_error(self.status, self.code, &self.message, g)
        } else {
            openai_error(self.status, self.code, &self.message, &self.kind, g)
        };
        retry_after(&mut r, self.retry_after);
        r
    }
}

/// A refusal with `Retry-After: 5`, the number every temporary refusal uses
/// (`crate::autoload::RETRY_AFTER_SECS`).
fn not_published(status: u16, code: plinth_core::msg::Coded, message: impl Into<String>, kind: &str) -> NotPublished {
    NotPublished {
        status,
        code,
        message: message.into(),
        kind: kind.to_string(),
        retry_after: Some(crate::autoload::RETRY_AFTER_SECS),
    }
}

/// `504 load_timeout` for a start that outlived the gateway's own wait (sections 4.4, 5.3): the
/// start is still running in the background, and the next request finds the instance ready.
fn load_timeout_answer(alias: &str, wait_secs: u64) -> NotPublished {
    NotPublished {
        status: 504,
        code: Coded::new(Code::LoadTimeout).with("seconds", wait_secs),
        message: format!("instance {alias:?} is still starting after {wait_secs} seconds. It keeps starting; the next request finds it ready."),
        kind: "load_timeout".to_string(),
        retry_after: None,
    }
}

/// The answer for a queue refusal (section 5.2). A stop or a crash that raced the wait is answered
/// from the state the runner reports now (`instance_stopping` / `instance_failed`); everything else
/// is `429 instance_busy` with `Retry-After`.
async fn queue_refusal_answer(reg: &InstanceRegistry, alias: &str, refusal: QueueRefusal) -> NotPublished {
    if let Some(now) = reg.get(alias).await {
        if matches!(now.view.state, RunnerState::Stopping | RunnerState::Stopped) {
            return not_published(503, Coded::new(Code::InstanceStopping).with("alias", alias), format!("instance {alias:?} is stopping; no new request is admitted to it"), "instance_stopping");
        }
        if now.view.state == RunnerState::Failed {
            return state_answer(alias, &now.view);
        }
    }
    match refusal {
        QueueRefusal::Stopping => not_published(503, Coded::new(Code::InstanceStopping).with("alias", alias), format!("instance {alias:?} is stopping; no new request is admitted to it"), "instance_stopping"),
        QueueRefusal::Failed(line) => {
            let msg = if line.is_empty() { format!("instance {alias:?} failed") } else { format!("instance {alias:?} failed: {line}") };
            not_published(503, Coded::new(Code::InstanceFailed).with("alias", alias).with("detail", line), msg, "instance_failed")
        }
        QueueRefusal::Busy | QueueRefusal::WaitTimeout => {
            not_published(429, Coded::new(Code::InstanceBusy).with("alias", alias), format!("instance {alias:?} is busy and its queue is full; try again in a few seconds"), "instance_busy")
        }
    }
}

/// The answer for the state the runner reports right now (sections 3, 4.4, 5.2): a state answer
/// comes from the live view, never from a stale port.
fn state_answer(alias: &str, view: &InstanceView) -> NotPublished {
    let detail = view.last_exit_line.clone().unwrap_or_default();
    match view.state {
        RunnerState::Stopped => not_published(503, Coded::new(Code::InstanceNotRunning).with("alias", alias), format!("instance {alias:?} is not running; start it first"), "instance_not_running"),
        RunnerState::Stopping => not_published(503, Coded::new(Code::InstanceStopping).with("alias", alias), format!("instance {alias:?} is stopping; no new request is admitted to it"), "instance_stopping"),
        RunnerState::Failed => not_published(
            503,
            Coded::new(Code::InstanceFailed).with("alias", alias).with("detail", detail.clone()),
            if detail.is_empty() { format!("instance {alias:?} failed") } else { format!("instance {alias:?} failed: {detail}") },
            "instance_failed",
        ),
        RunnerState::Starting | RunnerState::Running => not_published(503, Coded::new(Code::InstanceStarting).with("alias", alias), format!("instance {alias:?} is still starting; try again in a few seconds"), "instance_starting"),
    }
}

/// The live view of one alias, or `instance_unknown` when nothing declares it.
async fn current_view(reg: &InstanceRegistry, alias: &str) -> std::result::Result<InstanceView, NotPublished> {
    reg.get(alias).await.map(|i| i.view).ok_or_else(|| {
        not_published(404, Coded::new(Code::InstanceUnknown).with("alias", alias), format!("there is no instance called {alias:?}"), "instance_unknown")
    })
}

/// Why an auto-load wait ended without the start succeeding (see [`start_flight`]).
enum StartWait {
    /// The gateway's own wait ran out: `504 load_timeout`, and the start goes on.
    Waiting,
    /// The start refused, verbatim: the engine's or the supervisor's words, never a verdict.
    Refused(ManageError),
}

/// One start per alias (section 5.3's single flight). The first request that names a stopped
/// instance starts it in a detached task, so its own wait can end (`504 load_timeout`) while the
/// start goes on; every request that arrives meanwhile waits on the same value instead of starting
/// a second one. Nothing here stops another instance: an auto-load may only start the one the
/// request named (section 9, invariant 2).
async fn start_flight(st: &Arc<GwState>, reg: &InstanceRegistry, alias: &str) -> std::result::Result<(), StartWait> {
    let key = alias.to_ascii_lowercase();
    let mut rx = {
        let mut flights = st.start_flights.lock().unwrap();
        match flights.get(&key) {
            Some(f) => f.rx.clone(),
            None => {
                let (tx, rx) = tokio::sync::watch::channel(None);
                flights.insert(key.clone(), StartFlight { rx: rx.clone() });
                let state = st.clone();
                let registry = reg.clone();
                let named = alias.to_string();
                tokio::spawn(async move {
                    let out = start_instance(&state, &registry, &named).await.map(|_| ());
                    let _ = tx.send(Some(out.clone()));
                    state.start_flights.lock().unwrap().remove(&named.to_ascii_lowercase());
                });
                rx
            }
        }
    };
    let wait = Duration::from_secs(st.auto_load().wait_secs.max(1));
    let waited = tokio::time::timeout(wait, rx.wait_for(|v| v.is_some())).await;
    let out = match waited {
        Ok(Ok(seen)) => match seen.as_ref() {
            Some(Ok(())) => Ok(()),
            Some(Err(e)) => Err(StartWait::Refused(e.clone())),
            // `wait_for` only resolves on the predicate, so there is always a value here.
            None => Ok(()),
        },
        // The sender is gone (the task ended without an answer): the next request starts it again.
        Ok(Err(_)) => Err(StartWait::Waiting),
        Err(_) => Err(StartWait::Waiting),
    };
    out
}

/// Waits up to `wait_secs` (the queue's own clock, `queue.wait_secs`) for `alias` to publish a
/// route. A crash, a stop or a stuck cleanup ends the wait at once; a timeout is `false`. Nothing
/// is answered here: the caller answers from the state the runner reports afterwards.
async fn wait_for_publish(reg: &InstanceRegistry, alias: &str, within: Duration) -> bool {
    let Some(runner) = reg.runner_handle(alias).await else {
        return false;
    };
    let mut events = runner.subscribe();
    let deadline = Instant::now() + within;
    loop {
        if runner.view().is_published() {
            return true;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return false;
        }
        match tokio::time::timeout(left, events.recv()).await {
            Ok(Ok(RunnerEvent::Running { .. })) => return runner.view().is_published(),
            Ok(Ok(RunnerEvent::Crashed { .. })) | Ok(Ok(RunnerEvent::Stopped { .. })) | Ok(Ok(RunnerEvent::CleanupStuck { .. })) => return false,
            Ok(Ok(_)) => {}
            Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {}
            Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => return false,
            Err(_elapsed) => return false,
        }
    }
}

/// `GET /i/<alias>/health` (section 3): this instance's own state, answered by the gateway and
/// never forwarded, so it answers for a stopped or failed instance too.
async fn instance_health(reg: &InstanceRegistry, alias: &str, mut g: LogGuard) -> Response {
    match reg.get(alias).await {
        None => openai_error(404, Coded::new(Code::InstanceUnknown).with("alias", alias), &format!("there is no instance called {alias:?}"), "instance_unknown", &mut g),
        Some(inst) => {
            g.entry.alias = Some(inst.definition.alias.clone());
            g.entry.route_kind = Some("path");
            g.entry.backend_port = inst.view.port;
            json_response(200, instance_status_json(&inst), &mut g)
        }
    }
}

/// Which instance answers `/v1/messages` itself (section 4.3): probed once per (alias, port) and
/// kept, because the answer belongs to the instance's engine and not to the gateway — two
/// instances may differ, and a relaunch on a new port is probed again. A probe that fails leaves
/// that instance on the translation path, as 0.1.7 did for an engine that does not answer
/// `/v1/messages`.
async fn native_messages_for(st: &Arc<GwState>, alias: &str, port: u16) -> bool {
    let key = (alias.to_ascii_lowercase(), port);
    if let Some(v) = st.native_messages.lock().unwrap().get(&key) {
        return *v;
    }
    let native = probe_native_messages(port).await;
    st.native_messages.lock().unwrap().insert(key, native);
    native
}

/// The same answer without a probe: the health view never waits five seconds for a capability.
fn cached_native_messages(st: &GwState, alias: &str, port: u16) -> bool {
    st.native_messages
        .lock()
        .unwrap()
        .get(&(alias.to_ascii_lowercase(), port))
        .copied()
        .unwrap_or(false)
}

/// `GET /v1/models` in multi-backend mode (section 4.2): every id in the routing map — each
/// instance's alias and `model_alias`, nothing else — with `loaded`/`engine_model` as annotations
/// that can only be `unknown` where the truth is not known (a probe that fails, times out or
/// answers garbage never adds, drops or renames an id). An engine's self-reported id is display
/// only: never a listed id, never routable.
async fn instances_models_listing(st: &Arc<GwState>, reg: &InstanceRegistry, map: &RoutingMap, mut g: LogGuard) -> Response {
    let listed = reg.list().await;
    let mut data: Vec<Value> = Vec::new();
    for e in map.entries() {
        let inst = listed.iter().find(|i| i.definition.alias.eq_ignore_ascii_case(&e.alias));
        let loaded = inst.is_some_and(|i| i.view.is_published());
        // Probed once per instance, not once per id: the probe is display only (section 4.2). The row it reads is the
        // one whose `id` is one of **this** entry's ids — never the first row of the engine's list, which may belong
        // to something else entirely (issue #282).
        let (engine_model, engine_architecture) = match inst.and_then(|i| i.view.port) {
            Some(port) if loaded => probe_engine_facts(st, port, &e.ids()).await,
            _ => (None, None),
        };
        for (n, id) in e.ids().iter().enumerate() {
            // A duplicated id routes nowhere and is therefore not listed (sections 4.1, 4.2).
            if !matches!(map.resolve(id), IdResolution::Found(a) if a.eq_ignore_ascii_case(&e.alias)) {
                continue;
            }
            let mut row = json!({"id": id, "object": "model", "owned_by": "plinth", "loaded": loaded, "instance": e.alias});
            let o = row.as_object_mut().expect("an object");
            if n == 0 {
                if let Some(ma) = &e.model_alias {
                    o.insert("model_alias".into(), json!(ma));
                }
                if inst.is_some_and(|i| i.definition.auto_load == crate::instances::AutoLoad::Allow) {
                    o.insert("auto_load".into(), json!(true));
                }
            }
            if loaded {
                o.insert("engine_model".into(), json!(engine_model.clone().unwrap_or_else(|| "unknown".to_string())));
                // the engine's own `architecture` object, passed on as it was answered: what it says it can read is
                // the engine's fact, not Plinth's, and an engine that says nothing adds nothing (issue #282)
                if let Some(a) = &engine_architecture {
                    o.insert("architecture".into(), a.clone());
                }
            }
            data.push(row);
        }
    }
    json_response(200, json!({"object": "list", "data": data}), &mut g)
}

/// `GET /i/<alias>/v1/models`: that instance's own ids (section 3) — the same map rows the
/// gateway listing carries for it, so the two can never disagree about which ids route.
async fn instance_models_for(map: &RoutingMap, reg: &InstanceRegistry, alias: &str, mut g: LogGuard) -> Response {
    let Some(entry) = map.by_alias(alias) else {
        return openai_error(404, Coded::new(Code::InstanceUnknown).with("alias", alias), &format!("there is no instance called {alias:?}"), "instance_unknown", &mut g);
    };
    let loaded = reg.get(alias).await.is_some_and(|i| i.view.is_published());
    let mut data: Vec<Value> = Vec::new();
    for id in entry.ids() {
        if !matches!(map.resolve(id), IdResolution::Found(a) if a.eq_ignore_ascii_case(&entry.alias)) {
            continue;
        }
        data.push(json!({"id": id, "object": "model", "owned_by": "plinth", "loaded": loaded, "instance": entry.alias}));
    }
    json_response(200, json!({"object": "list", "data": data}), &mut g)
}

/// What the running engine answers about **this target**, display only (section 4.2): the id it names, and the
/// `architecture` object of its own model row — the place its `input_modalities` lives (issue #282).
///
/// The row is found by identity, the way the routing map matches an id (trimmed, case-insensitive): the row whose
/// `id` is one of `ids`. The first row of the list is never taken as the target's, so a list that holds no row for
/// this target, or two rows that both claim its name, answers nothing — and an annotation that is not known is
/// omitted, never guessed. A probe that fails, times out or answers non-JSON answers nothing too.
async fn probe_engine_facts(st: &Arc<GwState>, port: u16, ids: &[&str]) -> (Option<String>, Option<Value>) {
    let url = format!("http://127.0.0.1:{port}/v1/models");
    let Ok(r) = st.http.get(&url).timeout(Duration::from_secs(2)).send().await else { return (None, None) };
    if !r.status().is_success() {
        return (None, None);
    }
    let Ok(v) = r.json::<Value>().await else { return (None, None) };
    let Some(data) = v.get("data").and_then(Value::as_array) else { return (None, None) };
    let Some(row) = target_row(data, ids) else { return (None, None) };
    (row.get("id").and_then(Value::as_str).map(str::to_string), row.get("architecture").cloned())
}

/// The row of an engine's `/v1/models` list that belongs to the target whose ids are `ids`, matched the way the
/// routing map matches an id (trimmed, case-insensitive).
///
/// `None` when no row carries one of the ids, and `None` when two rows both claim them: neither is an answer about
/// this target, and the first row of the list is never taken as its own. A row without an `id` is nobody's.
fn target_row<'a>(data: &'a [Value], ids: &[&str]) -> Option<&'a Value> {
    let wanted: Vec<String> = ids.iter().map(|id| id.trim().to_ascii_lowercase()).filter(|id| !id.is_empty()).collect();
    if wanted.is_empty() {
        return None;
    }
    let mut found: Option<&'a Value> = None;
    for row in data {
        let Some(id) = row.get("id").and_then(Value::as_str) else { continue };
        if !wanted.iter().any(|w| w == &id.trim().to_ascii_lowercase()) {
            continue;
        }
        if found.is_some() {
            // two rows claim this target's name: which one is its own answer is not something this reader can say
            return None;
        }
        found = Some(row);
    }
    found
}

/// Forwards to one instance (section 4.3: one shared HTTP client, streaming pass-through, the
/// per-request metrics tap) carrying its queue permit to the end of the stream.
#[allow(clippy::too_many_arguments)]
async fn proxy_instance(
    st: &Arc<GwState>,
    mut g: LogGuard,
    target: &InstanceTarget,
    method: &Method,
    path_and_query: &str,
    headers: &HeaderMap,
    body: Bytes,
    anthropic_errors: bool,
    permit: QueuePermit,
) -> Response {
    let url = format!("http://127.0.0.1:{}{path_and_query}", target.port);
    let mut rq = if let Some(pin) = g.desktop_chat.take() {
        if pin.run.alias != target.alias || pin.port != target.port || !pin.current(st).await {
            return changed_chat(&mut g);
        }
        let state = st.clone();
        // HTTP/1 consumes the body only on the connected socket. If the port was
        // recycled while connecting, fail before yielding a single application byte.
        st.desktop_http.post(&url).header(header::CONTENT_LENGTH, body.len())
            .body(reqwest::Body::wrap_stream(futures_util::stream::once(async move {
                if !pin.current(&state).await {
                    return Err(std::io::Error::other("model changed during dispatch"));
                }
                Ok(body)
            })))
    } else {
        let rq = st.http.request(method.clone(), &url);
        if method == Method::POST { rq.body(body) } else { rq }
    };
    if let Some(ct) = headers.get(header::CONTENT_TYPE) {
        rq = rq.header(header::CONTENT_TYPE, ct);
    }
    match rq.send().await {
        Ok(up) => {
            let status = StatusCode::from_u16(up.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
            let ct = up
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| HeaderValue::from_bytes(v.as_bytes()).ok())
                .unwrap_or_else(|| HeaderValue::from_static("application/json"));
            let is_sse = ct.to_str().is_ok_and(|c| c.starts_with("text/event-stream"));
            let tap = g.attach_tap(is_sse);
            let stream: ByteStream = Box::pin(up.bytes_stream().map(move |r| {
                if let (Ok(b), Some(t)) = (&r, &tap) {
                    t.lock().unwrap().push(b);
                }
                r.map_err(std::io::Error::other)
            }));
            stream_response_permit(status, ct, stream, g, Some(permit))
        }
        Err(e) => {
            drop(permit);
            let msg = format!("The model engine did not answer ({e}). It may have stopped or may still be loading.");
            let c = Coded::new(Code::EngineUnavailable).with("detail", e.to_string());
            if anthropic_errors {
                anthropic_error(502, c, &msg, &mut g)
            } else {
                openai_error(502, c, &msg, "engine_unavailable", &mut g)
            }
        }
    }
}

/// `/v1/messages` translation for one instance (section 4.3: the probe result is a field of
/// the instance's backend, so two instances may differ), carrying its queue permit.
#[allow(clippy::too_many_arguments)]
async fn translated_messages_permit(st: &Arc<GwState>, mut g: LogGuard, target: &InstanceTarget, req: Value, api_thinking_off: bool, permit: QueuePermit) -> Response {
    g.entry.translated = true;
    let requested_model = req.get("model").and_then(Value::as_str).unwrap_or(&target.alias).to_string();
    let chat = match anthropic::to_chat_request(&req, &target.alias) {
        Ok(c) => c,
        Err(m) => {
            drop(permit);
            return anthropic_error(400, Coded::new(Code::InvalidRequest).with("detail", m.clone()), &m, &mut g);
        }
    };
    let mut chat = chat;
    thinking::apply_translated(&req, &mut chat, target.engine, api_thinking_off);
    let stream = chat.get("stream").and_then(Value::as_bool).unwrap_or(false);
    let url = format!("http://127.0.0.1:{}/v1/chat/completions", target.port);
    let up = match st.http.post(&url).json(&chat).send().await {
        Ok(r) => r,
        Err(e) => {
            drop(permit);
            return anthropic_error(502, Coded::new(Code::EngineUnavailable).with("detail", e.to_string()), &format!("The model engine did not answer ({e}). It may have stopped or may still be loading."), &mut g);
        }
    };
    let status = up.status();
    if !status.is_success() {
        let body = up.bytes().await.unwrap_or_default();
        drop(permit);
        let m = anthropic::upstream_error_message(&body);
        return anthropic_error(status.as_u16(), Coded::new(Code::EngineError).with("detail", m.clone()), &m, &mut g);
    }
    let tap = g.attach_tap(stream);
    if !stream {
        let bytes = up.bytes().await.ok();
        drop(permit);
        if let (Some(b), Some(t)) = (&bytes, &tap) {
            t.lock().unwrap().push(b);
        }
        return match bytes.and_then(|b| serde_json::from_slice::<Value>(&b).ok()) {
            Some(v) => json_response(200, anthropic::to_message(&v, &requested_model), &mut g),
            None => anthropic_error(502, Coded::new(Code::EngineBadJson), "the engine returned an answer that is not valid JSON", &mut g),
        };
    }
    let tr = Arc::new(Mutex::new(anthropic::StreamTranslator::new(&requested_model)));
    let tr2 = tr.clone();
    let events = up.bytes_stream().map(move |r| {
        if let (Ok(b), Some(t)) = (&r, &tap) {
            t.lock().unwrap().push(b);
        }
        let evs = match r {
            Ok(b) => tr.lock().unwrap().push(&b),
            Err(e) => tr.lock().unwrap().error(&e.to_string()),
        };
        futures_util::stream::iter(evs.into_iter().map(Ok::<_, std::io::Error>))
    });
    let tail = futures_util::stream::once(async move {
        let evs = tr2.lock().unwrap().finish();
        futures_util::stream::iter(evs.into_iter().map(Ok::<_, std::io::Error>))
    });
    let body: ByteStream = Box::pin(events.chain(tail).flatten());
    stream_response_permit(StatusCode::OK, HeaderValue::from_static("text/event-stream; charset=utf-8"), body, g, Some(permit))
}

const MODEL_LIST_LIMIT: usize = 1 << 20;

fn record_models(discovered: &Mutex<DiscoveredModels>, request: u64, list: Option<&Value>) {
    let ids = list.and_then(|v| v["data"].as_array()).into_iter().flatten()
        .filter(|row| row["loaded"] != false)
        .filter_map(|row| row["id"].as_str().map(str::to_owned)).collect();
    let mut latest = discovered.lock().unwrap();
    if request > latest.request {
        *latest = DiscoveredModels { request, ids };
    }
}

/// Observe the existing upstream stream without probing, changing bytes, or delaying chunks.
/// Only complete plain model lists can authorize additional IDs. Bound the extra copy to 1 MiB.
fn observe_models(mut stream: ByteStream, discovered: Arc<Mutex<DiscoveredModels>>, request: u64) -> ByteStream {
    let mut buf = Some(Vec::new());
    Box::pin(futures_util::stream::poll_fn(move |cx| {
        let next = stream.as_mut().poll_next(cx);
        match &next {
            Poll::Ready(Some(Ok(chunk))) => {
                if let Some(bytes) = &mut buf {
                    if bytes.len() + chunk.len() <= MODEL_LIST_LIMIT {
                        bytes.extend_from_slice(chunk);
                    } else {
                        buf = None;
                    }
                }
            }
            Poll::Ready(None) => {
                let list = buf.take().and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
                record_models(&discovered, request, list.as_ref());
            }
            Poll::Ready(Some(Err(_))) => buf = None,
            Poll::Pending => {}
        }
        next
    }))
}

fn direct_model_listing(method: &Method, path_and_query: &str, url: &str, up: &reqwest::Response) -> bool {
    // Reqwest normalizes HTTP :80 away. Compare both complete URLs under the same rules.
    method == Method::GET
        && matches!(path_and_query, "/v1/models" | "/v1/models/")
        && up.status() == StatusCode::OK
        && reqwest::Url::parse(url).is_ok_and(|requested| &requested == up.url())
}

async fn proxy(
    st: &Arc<GwState>,
    mut g: LogGuard,
    backend: &ActiveBackend,
    method: &Method,
    path_and_query: &str,
    headers: &HeaderMap,
    body: Bytes,
    anthropic_errors: bool,
    discovered: Arc<Mutex<DiscoveredModels>>,
) -> Response {
    let url = format!("http://127.0.0.1:{}{path_and_query}", backend.port);
    let mut rq = st.http.request(method.clone(), &url);
    if let Some(ct) = headers.get(header::CONTENT_TYPE) {
        rq = rq.header(header::CONTENT_TYPE, ct);
    }
    if method == Method::POST {
        rq = rq.body(body);
    }
    match rq.send().await {
        Ok(up) => {
            let status = StatusCode::from_u16(up.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
            let ct = up
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| HeaderValue::from_bytes(v.as_bytes()).ok())
                .unwrap_or_else(|| HeaderValue::from_static("application/json"));
            let is_sse = ct.to_str().is_ok_and(|c| c.starts_with("text/event-stream"));
            let tap = g.attach_tap(is_sse);
            let listing = direct_model_listing(method, path_and_query, &url, &up);
            let stream: ByteStream = Box::pin(up.bytes_stream().map(move |r| {
                if let (Ok(b), Some(t)) = (&r, &tap) {
                    t.lock().unwrap().push(b);
                }
                r.map_err(std::io::Error::other)
            }));
            let stream = if listing { observe_models(stream, discovered, g.entry.id) } else { stream };
            stream_response(status, ct, stream, g)
        }
        Err(e) => {
            let msg = format!("The model engine did not answer ({e}). It may have stopped or may still be loading.");
            let c = Coded::new(Code::EngineUnavailable).with("detail", e.to_string());
            if anthropic_errors {
                anthropic_error(502, c, &msg, &mut g)
            } else {
                openai_error(502, c, &msg, "engine_unavailable", &mut g)
            }
        }
    }
}

/// The body `engine` receives: the client's own JSON, with the engine's "no thinking" (or "thinking") field written in
/// when the request asked for it ([`crate::thinking`]). Anything else is passed on exactly as it arrived.
fn rewrite_thinking(parsed: Option<&Value>, bytes: Bytes, engine: Option<EngineId>, default_off: bool) -> Bytes {
    let Some(body) = parsed else { return bytes };
    let mut out = body.clone();
    match thinking::apply(&mut out, engine, default_off) {
        Some(_) => serde_json::to_vec(&out).map(Bytes::from).unwrap_or(bytes),
        None => bytes,
    }
}

async fn translated_messages(st: &Arc<GwState>, mut g: LogGuard, backend: &ActiveBackend, req: Value, api_thinking_off: bool) -> Response {
    g.entry.translated = true;
    let requested_model = req.get("model").and_then(Value::as_str).unwrap_or(&backend.alias).to_string();
    let mut chat = match anthropic::to_chat_request(&req, &backend.alias) {
        Ok(c) => c,
        Err(m) => return anthropic_error(400, Coded::new(Code::InvalidRequest).with("detail", m.clone()), &m, &mut g),
    };
    // Anthropic's `thinking` object is dropped by the translation, so its ask is carried into the chat body here.
    thinking::apply_translated(&req, &mut chat, backend.engine, api_thinking_off);
    let stream = chat.get("stream").and_then(Value::as_bool).unwrap_or(false);
    let url = format!("http://127.0.0.1:{}/v1/chat/completions", backend.port);
    let up = match st.http.post(&url).json(&chat).send().await {
        Ok(r) => r,
        Err(e) => {
            return anthropic_error(
                502,
                Coded::new(Code::EngineUnavailable).with("detail", e.to_string()),
                &format!("The model engine did not answer ({e}). It may have stopped or may still be loading."),
                &mut g,
            )
        }
    };
    let status = up.status();
    if !status.is_success() {
        let body = up.bytes().await.unwrap_or_default();
        let m = anthropic::upstream_error_message(&body);
        return anthropic_error(status.as_u16(), Coded::new(Code::EngineError).with("detail", m.clone()), &m, &mut g);
    }
    // the engine's own answer (chat completions) is what carries usage and timings
    let tap = g.attach_tap(stream);
    if !stream {
        let bytes = up.bytes().await.ok();
        if let (Some(b), Some(t)) = (&bytes, &tap) {
            t.lock().unwrap().push(b);
        }
        return match bytes.and_then(|b| serde_json::from_slice::<Value>(&b).ok()) {
            Some(v) => json_response(200, anthropic::to_message(&v, &requested_model), &mut g),
            None => anthropic_error(502, Coded::new(Code::EngineBadJson), "the engine returned an answer that is not valid JSON", &mut g),
        };
    }
    let tr = Arc::new(Mutex::new(anthropic::StreamTranslator::new(&requested_model)));
    let tr2 = tr.clone();
    let events = up.bytes_stream().map(move |r| {
        if let (Ok(b), Some(t)) = (&r, &tap) {
            t.lock().unwrap().push(b);
        }
        let evs = match r {
            Ok(b) => tr.lock().unwrap().push(&b),
            Err(e) => tr.lock().unwrap().error(&e.to_string()),
        };
        futures_util::stream::iter(evs.into_iter().map(Ok::<_, std::io::Error>))
    });
    let tail = futures_util::stream::once(async move {
        let evs = tr2.lock().unwrap().finish();
        futures_util::stream::iter(evs.into_iter().map(Ok::<_, std::io::Error>))
    });
    let body: ByteStream = Box::pin(events.chain(tail).flatten());
    stream_response(StatusCode::OK, HeaderValue::from_static("text/event-stream; charset=utf-8"), body, g)
}

// ---------------------------------------------------------------------------------------------
// management API: /plinth/v1/...

fn query_param<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    query.trim_start_matches('?').split('&').find_map(|kv| kv.split_once('=').filter(|(k, _)| *k == key).map(|(_, v)| v))
}

fn manage_error(g: &mut LogGuard, e: crate::manage::ManageError) -> Response {
    g.entry.error = Some(e.message.clone());
    json_response(e.status, json!({"error": {"message": e.message, "type": e.code, "code": e.code, "params": e.params}}), g)
}

/// The gateway's own state for the app's Settings and the `/admin` status section. No key is ever part of it.
/// In multi-backend mode it gains `instances` (section 4.5) and keeps `model` (the metrics model
/// status of `default`) exactly as before, so the 0.1.7 Settings page shows the same thing.
/// `gpu` is the cards-and-memory view: the monitor's sample, else a probe kept for ten seconds.
fn status_view(st: &Arc<GwState>, svc: Option<&MetricsService>, mg: Option<&dyn Management>, instances: Option<Vec<Value>>, gpu: Value) -> Value {
    let sec = st.security.read().unwrap().clone();
    let idle = st.sessions.timings().0.as_secs();
    json!({
        "gateway": "ok",
        // The gateway's own version: the dashboard shows it beside the program's.
        "version": env!("CARGO_PKG_VERSION"),
        "pid": std::process::id(),
        "port": st.listen.read().unwrap().port(),
        "uptime_secs": st.started.elapsed().as_secs(),
        "listen": st.listen.read().unwrap().to_string(),
        "backend": st.backend.read().unwrap().clone(),
        "instances": instances,
        "remote": { "enabled": sec.remote, "management_remote": sec.management_remote, "loopback_exempt": sec.loopback_exempt },
        "lan": { "enabled": sec.remote, "require_key": sec.remote && sec.lan_require_key },
        // How many `/admin` sessions are live (never which ones: no cookie is ever part of an answer).
        "sessions": st.sessions.len(),
        "session_idle_secs": idle,
        "clients": st.clients_json(),
        "recent_log": st.recent.lock().unwrap().iter().cloned().collect::<Vec<_>>(),
        "program": st.admin.read().unwrap().as_ref().map(|a| a.program_settings()).unwrap_or(Value::Null),
        "model": svc.map(|m| m.model_status()),
        "load": mg.map(|m| m.load_state()),
        // Cards and their memory for the dashboard: the monitor's own sample when it runs, else a probe kept for a while.
        "gpu": gpu,
        "audit_entries": st.audit.len(),
    })
}

/// The cards and their memory, for the dashboard. The metrics service's newest sample when it is there (it is the same
/// numbers the app's monitor shows); otherwise this PC is probed, and the answer kept for ten seconds, so a page that
/// reads the status every few seconds does not start `nvidia-smi` every time.
async fn gpu_view(st: &Arc<GwState>, svc: Option<&MetricsService>) -> Value {
    if let Some(sample) = svc.and_then(|m| m.latest()) {
        let gpus: Vec<Value> = sample
            .gpus
            .iter()
            .map(|g| {
                json!({
                    "index": g.index,
                    "name": g.name,
                    "vram_used_mib": g.vram_used_mib,
                    "vram_total_mib": g.vram_total_mib,
                    "util_percent": g.gpu_util_percent,
                    "temperature_c": g.temperature_c,
                    "source": g.source,
                })
            })
            .collect();
        return json!({
            "source": "monitor",
            "gpus": gpus,
            "ram": sample.ram.as_ref().map(|r| json!({ "used_bytes": r.used_bytes, "total_bytes": r.total_bytes })),
        });
    }
    if let Some((at, v)) = st.gpu_cache.lock().unwrap().as_ref() {
        if at.elapsed() < Duration::from_secs(10) {
            return v.clone();
        }
    }
    let facts = tokio::task::spawn_blocking(crate::hardware::HardwareFacts::probe_basic).await.unwrap_or_default();
    let gpus: Vec<Value> = facts
        .gpus
        .iter()
        .enumerate()
        .map(|(i, g)| {
            let total = g.vram_total_mib;
            json!({
                "index": i,
                "name": g.name,
                "vram_used_mib": g.vram_free_mib.zip(Some(total)).map(|(free, t)| t.saturating_sub(free)),
                "vram_total_mib": total,
                "util_percent": Value::Null,
                "temperature_c": Value::Null,
                "source": "probe",
            })
        })
        .collect();
    let v = json!({
        "source": "probe",
        "gpus": gpus,
        "ram": if facts.ram_total_bytes > 0 { json!({ "used_bytes": facts.ram_total_bytes.saturating_sub(facts.ram_free_bytes.unwrap_or(facts.ram_total_bytes)), "total_bytes": facts.ram_total_bytes }) } else { Value::Null },
    });
    *st.gpu_cache.lock().unwrap() = Some((Instant::now(), v.clone()));
    v
}

/// Addresses, clients and the LAN switches, for the `/admin` settings section and `POST /plinth/v1/net`.
///
/// `can_switch` says whether *this* caller's `POST` would go through, so the page never offers a switch that the
/// gateway would refuse: a management admission (no-key LAN, or the management key), no-key LAN mode itself (a
/// loopback client is admitted there too), or the loopback exemption. With the LAN mode off and nothing else on, a
/// request from this PC still needs the local management token, which only the desktop app has, so the page shows the
/// switches disabled and points at the app.
fn net_view(st: &Arc<GwState>, admitted: Option<security::Auth>, from_this_pc: bool) -> Value {
    let sec = st.security.read().unwrap().clone();
    let can_switch = st.admin.read().unwrap().is_some()
        && (admitted.is_some_and(|a| a.is_management()) || sec.lan_without_key() || (from_this_pc && sec.loopback_exempt));
    let port = st.listen.read().unwrap().port();
    // Only addresses the gateway would actually accept (a Tailscale/CGNAT `100.64/10` or a VPN benchmark address is
    // refused as a public source, so it must not be offered as a URL).
    let lan: Vec<IpAddr> = crate::net::lan_ipv4_addresses().into_iter().map(|a| IpAddr::V4(a.ip)).filter(|ip| security::is_private_lan(*ip)).collect();
    let mut urls: Vec<String> = lan.iter().map(|ip| format!("http://{ip}:{port}/v1")).collect();
    let mut admin_urls: Vec<String> = lan.iter().map(|ip| format!("http://{ip}:{port}/admin")).collect();
    let loopback = format!("http://127.0.0.1:{port}");
    if sec.remote {
        urls.push(format!("{loopback}/v1"));
        admin_urls.push(format!("{loopback}/admin"));
    } else {
        urls = vec![format!("{loopback}/v1")];
        admin_urls = vec![format!("{loopback}/admin")];
    }
    json!({
        "bind": st.listen.read().unwrap().to_string(),
        "port": port,
        "lan": { "enabled": sec.remote, "require_key": sec.remote && sec.lan_require_key },
        "can_switch": can_switch,
        "urls": urls,
        "admin_urls": admin_urls,
        "clients": st.clients_json(),
        "program": st.admin.read().unwrap().as_ref().map(|a| a.program_settings()).unwrap_or(Value::Null),
    })
}

/// Whether a 0.1.7 load request names the model this instance records (section 6.4): the library
/// id it was saved under, its file name, the name without `.gguf`, or an id clients route by
/// (`model_alias`, `alias`). Anything else names a model no instance declares.
fn names_the_model(definition: &Instance, asked: &str) -> bool {
    let asked = asked.trim();
    if asked.is_empty() {
        return false;
    }
    let name = definition.model.name.as_str();
    let stem = name.strip_suffix(".gguf").unwrap_or(name);
    asked.eq_ignore_ascii_case(&definition.model.library_id)
        || asked.eq_ignore_ascii_case(name)
        || asked.eq_ignore_ascii_case(stem)
        || asked.eq_ignore_ascii_case(&definition.alias)
        || definition.model_alias.as_deref().is_some_and(|m| asked.eq_ignore_ascii_case(m))
}

fn unknown_rerank_model(id: String, known: Vec<String>, g: &mut LogGuard) -> Response {
    let msg = format!("no instance declares {id:?}; known ids: {}", known.join(", "));
    let c = Coded::new(Code::ModelNotFound).with("id", id).with("known", json!(known));
    openai_error(404, c, &msg, "model_not_found", g)
}

/// The 503 0.1.7 answered with when no model was running (`no_model_running`), used by the two
/// legacy routes when the library has no `default` instance: an old client cannot tell that
/// anything changed (section 6.4).
fn no_model_running(g: &mut LogGuard) -> Response {
    openai_error(503, Coded::new(Code::NoModelRunning), "No model is running yet. Start one in Plinth, then try again.", "no_model_running", g)
}

/// `POST /plinth/v1/models/load` in multi-instance mode (section 6.4): 0.1.7's request and answer
/// shapes, driving the `default` instance. 0.1.7 stopped the model it had and loaded the one the
/// request named; here that is one stop and one start of `default` — through the same single
/// flight a request-driven start uses (section 5.3), and never a stop of any other instance.
///
/// The definition, not the request, decides which model `default` runs: a request that names
/// another model has no instance to start, because 0.1.9 has no model switch on request (section
/// 5.3) — it is answered `model_not_found` with the routed ids, exactly as a request naming an
/// unknown model is.
async fn legacy_load(st: &Arc<GwState>, registry: &InstanceRegistry, g: &mut LogGuard, body: Body, max_body: usize) -> Response {
    let bytes = match axum::body::to_bytes(body, max_body).await {
        Ok(b) => b,
        Err(_) => return openai_error(413, Coded::new(Code::RequestTooLarge), "the request is too large", "request_too_large", g),
    };
    let req: crate::manage::LoadRequest = match serde_json::from_slice(&bytes) {
        Ok(r) => r,
        Err(e) => return openai_error(400, Coded::new(Code::InvalidLoadRequest).with("detail", e.to_string()), &format!("the request body is not a valid load request: {e}"), "invalid_request", g),
    };
    let asked = req.model.clone();
    g.entry.model = Some(asked.clone());
    let Some(inst) = registry.get(DEFAULT_ALIAS).await else {
        return no_model_running(g);
    };
    if !names_the_model(&inst.definition, &asked) {
        let known = registry.snapshot().await.known_ids();
        let list = known.join(", ");
        let c = Coded::new(Code::ModelNotFound)
            .with("id", asked.clone())
            .with("known", Value::Array(known.into_iter().map(Value::String).collect()));
        return openai_error(404, c, &format!("no instance declares {asked:?}; known ids: {list}"), "model_not_found", g);
    }
    // 0.1.7's load replaced what ran: stop `default` first, through the registry's own stop so the
    // queue and the run folder follow (section 5.2), then start it.
    if matches!(inst.view.state, RunnerState::Running | RunnerState::Starting | RunnerState::Stopping) {
        if let Err(e) = stop_instance(registry, DEFAULT_ALIAS).await {
            return manage_error(g, e);
        }
    }
    let started = start_flight(st, registry, DEFAULT_ALIAS).await;
    let now = registry.get(DEFAULT_ALIAS).await;
    // A start that refused answers in its own words, never as a verdict of Plinth's (section 9,
    // invariant 6); a start that did not publish yet is 0.1.7's `202 loading`.
    if let Err(StartWait::Refused(e)) = &started {
        return manage_error(g, e.clone());
    }
    if let Some(i) = &now {
        if i.view.state == RunnerState::Failed && !i.view.is_published() {
            let detail = i.view.last_exit_line.clone().unwrap_or_default();
            let msg = if detail.is_empty() { "the default instance failed".to_string() } else { format!("the default instance failed: {detail}") };
            return openai_error(503, Coded::new(Code::InstanceFailed).with("alias", DEFAULT_ALIAS).with("detail", detail), &msg, "instance_failed", g);
        }
    }
    let ready = now.as_ref().is_some_and(|i| i.view.is_published());
    let alias = now.as_ref().map(|i| i.definition.model_alias.clone().unwrap_or_else(|| i.definition.alias.clone()));
    let body = json!({
        "model": asked,
        "accepted": true,
        "ready": ready,
        "state": if ready { "ready" } else { "loading" },
        "alias": alias,
        "notes": Vec::<String>::new(),
    });
    json_response(if ready { 200 } else { 202 }, body, g)
}

/// `POST /plinth/v1/stop` in multi-instance mode (section 6.4): 0.1.7's answer, driving the
/// `default` instance and nothing else.
async fn legacy_stop(registry: &InstanceRegistry, g: &mut LogGuard) -> Response {
    if registry.get(DEFAULT_ALIAS).await.is_none() {
        return no_model_running(g);
    }
    match stop_instance(registry, DEFAULT_ALIAS).await {
        Ok(_) => json_response(200, json!({"stopped": true}), g),
        Err(e) => manage_error(g, e),
    }
}

/// The instance definition and lifecycle routes (docs/instances-v1.md section 4.6):
///
/// * `GET  /plinth/v1/instances` — every instance: definition + state + port + pid + last exit.
/// * `POST /plinth/v1/instances` — create a definition (`201`, `409 instance_alias_conflict`,
///   `400 instance_invalid`); answered only after the routing map has been rebuilt, which the
///   registry does before `create` returns (section 4.1's read-your-writes point).
/// * `DELETE /plinth/v1/instances/<alias>` — remove a stopped definition (`200 {"removed":true}`,
///   `409 instance_running` while running/starting, `404 instance_unknown`).
/// * `POST /plinth/v1/instances/<alias>/start|stop|restart` — drive the registry's own runner.
/// * `POST /plinth/v1/instances/<alias>/engine` — pin an installed build or follow the active
///   one (`{"build":"<folder>"}` or `{"follow_active":true}`); refused while running.
/// * `GET  /plinth/v1/instances/<alias>/logs?lines=80` — the tail of `last_run.run_dir`.
/// * `POST /plinth/v1/instances/migrate` — the manual form of the eager migration (section 7's
///   `plinth instance migrate`); answered after the routing map has been rebuilt.
///
/// A gateway the host gave no registry serves 0.1.7 exactly, and `/plinth/v1/instances` is a 404
/// there as it always was.
async fn instances_management(
    st: &Arc<GwState>,
    g: &mut LogGuard,
    method: &Method,
    path: &str,
    rest: &str,
    query: &str,
    body: Body,
    max_body: usize,
) -> Response {
    let not_found = |g: &mut LogGuard| {
        openai_error(
            404,
            Coded::new(Code::RouteNotFound).with("method", method.as_str()).with("path", path),
            &format!("{method} {path} is not a Plinth management route"),
            "not_found",
            g,
        )
    };
    let Some(registry) = ({ st.registry.read().unwrap().clone() }) else {
        return not_found(g);
    };
    let parts: Vec<&str> = rest.trim_matches('/').split('/').filter(|p| !p.is_empty()).collect();
    match (parts.len(), method.as_str()) {
        // The collection: list, or create one definition.
        (0, "GET") => {
            let listed = registry.list().await;
            let rows: Vec<Value> = listed.iter().map(instance_json).collect();
            json_response(200, json!({"schema": crate::instances::SCHEMA, "instances": rows}), g)
        }
        (0, "POST") => {
            let bytes = match axum::body::to_bytes(body, max_body).await {
                Ok(b) => b,
                Err(_) => return openai_error(413, Coded::new(Code::RequestTooLarge), "the request is too large", "request_too_large", g),
            };
            let definition = match instance_from_body(&bytes) {
                Ok(d) => d,
                Err(e) => return manage_error(g, invalid_definition(e)),
            };
            match registry.create(definition).await {
                // The registry rebuilt the routing map before answering (section 4.1): a request
                // naming the new id, issued after this 201, cannot be answered `model_not_found`.
                Ok(created) => json_response(201, json!(created), g),
                Err(e) => manage_error(g, e),
            }
        }
        // The manual form of the 0.1.x migration (section 7): the CLI's `plinth instance migrate`. It
        // writes `default` only when the library has no record yet (section 6.3) and answers after the
        // routing map has been rebuilt, so a request naming the new alias is routed, never 404.
        (1, "POST") if parts[0] == "migrate" => {
            let bytes = match axum::body::to_bytes(body, max_body).await {
                Ok(b) => b,
                Err(_) => return openai_error(413, Coded::new(Code::RequestTooLarge), "the request is too large", "request_too_large", g),
            };
            let no_hash = serde_json::from_slice::<Value>(&bytes).ok().and_then(|v| v.get("no_hash").and_then(Value::as_bool)).unwrap_or(false);
            match crate::instances::migrate_default(registry.library(), None, no_hash) {
                Ok(outcome) => {
                    // Read-your-writes (section 4.1): the new file is in the map before this answers.
                    registry.refresh().await;
                    json_response(200, migration_json(&outcome), g)
                }
                Err(e) => manage_error(g, e),
            }
        }
        (1, "DELETE") => {
            let alias = parts[0];
            match registry.remove(alias).await {
                Ok(()) => json_response(200, json!({"removed": true, "alias": alias}), g),
                Err(e) => manage_error(g, e),
            }
        }
        (2, "POST") => {
            let alias = parts[0];
            let answer = match parts[1] {
                "start" => start_instance(st, &registry, alias).await,
                "stop" => stop_instance(&registry, alias).await,
                // The build choice of a stopped instance (issue #313): pin an installed build or
                // follow the active one, answered after the store and the entries agree.
                "engine" => change_instance_engine(&registry, alias, body, max_body).await,
                // Section 4.6: stop then start, reported as two operations.
                "restart" => match stop_for_action(&registry, alias, true).await {
                    Ok(stopped) => start_instance(st, &registry, alias).await.map(|started| {
                        json!({
                            "schema": crate::instances::SCHEMA,
                            "alias": alias,
                            "state": started["state"].clone(),
                            "stop": stopped,
                            "start": started,
                        })
                    }),
                    Err(e) => Err(e),
                },
                _ => return not_found(g),
            };
            match answer {
                Ok(v) => json_response(200, v, g),
                Err(e) => manage_error(g, e),
            }
        }
        (2, "GET") if parts[1] == "logs" => {
            let lines: usize = query_param(query, "lines").and_then(|v| v.parse().ok()).unwrap_or(80).min(10_000);
            match logs_instance(&registry, parts[0], lines).await {
                Ok(v) => json_response(200, v, g),
                Err(e) => manage_error(g, e),
            }
        }
        _ => not_found(g),
    }
}

/// `POST /plinth/v1/instances/<alias>/engine` (issue #313, section 4.6): choose the installed
/// build an instance runs, either by pinning one (`{"build": "b12971-cuda12"}` or
/// `{"build_dir": "engines/llama_cpp/b12971-cuda12"}`) or by following the engine's active build
/// (`{"follow_active": true}`). Nothing is installed or imported here, and a build that is not in
/// the library is a 400 `instance_invalid` — the same refusal `plinth instance engine --build`
/// gives. A running instance is refused with 409 `instance_running`: it keeps the build it started
/// with until the person stops it.
async fn change_instance_engine(registry: &InstanceRegistry, alias: &str, body: Body, max_body: usize) -> std::result::Result<Value, ManageError> {
    let Some(inst) = registry.get(alias).await else {
        return Err(ManageError::new(404, Code::InstanceUnknown, format!("there is no instance called {alias:?}")).with("alias", alias));
    };
    let bytes = axum::body::to_bytes(body, max_body).await.map_err(|_| ManageError::new(413, Code::RequestTooLarge, "the request is too large"))?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|e| invalid_definition(format!("the request body is not valid JSON: {e}")))?;
    let Some(obj) = value.as_object() else {
        return Err(invalid_definition("the request body must be one object".to_string()));
    };
    if let Some(extra) = obj.keys().find(|k| !matches!(k.as_str(), "follow_active" | "build" | "build_dir")) {
        return Err(invalid_definition(format!("the unknown field {extra:?}: send `follow_active` or `build`/`build_dir`")));
    }
    let engine = inst.definition.engine.id;
    let lib = registry.library();
    let chosen = match (obj.get("follow_active"), obj.get("build"), obj.get("build_dir")) {
        (Some(Value::Bool(true)), None, None) => crate::instances::EngineRef::follow_active(engine),
        (Some(other), _, _) if other != &Value::Bool(true) => {
            return Err(invalid_definition(format!("follow_active must be true, and it is {other}; to pin a build send `build`")));
        }
        (None, Some(Value::String(word)), None) => {
            let build = crate::instances::choose_installed_build(lib, engine, word).map_err(invalid_definition)?;
            crate::instances::EngineRef::from_build(&build, lib)
        }
        (None, None, Some(Value::String(dir))) => {
            let build = crate::instances::choose_installed_build(lib, engine, dir).map_err(invalid_definition)?;
            crate::instances::EngineRef::from_build(&build, lib)
        }
        (None, Some(other), None) | (None, None, Some(other)) => {
            return Err(invalid_definition(format!("the build must be one string, and it is {other}")));
        }
        _ => {
            return Err(invalid_definition(
                "send exactly one of `follow_active: true`, `build` (a build folder or version) or `build_dir` (engines/<engine>/<folder>)".to_string(),
            ));
        }
    };
    let updated = registry.set_engine(alias, chosen).await?;
    let mut answer = match registry.get(alias).await {
        Some(now) => instance_json(&now),
        None => json!({ "schema": crate::instances::SCHEMA, "alias": updated.alias, "definition": updated }),
    };
    answer["changed"] = json!(true);
    Ok(answer)
}

/// One listing row (section 4.6): the record itself plus the runner's live state, the port and pid
/// of the current launch, and the last exit as the engine worded it.
fn instance_json(i: &RegistryInstance) -> Value {
    json!({
        "alias": i.definition.alias,
        "state": i.view.state.as_str(),
        "port": i.view.port,
        "pid": i.view.pid,
        "run_dir": i.view.run_dir.as_ref().map(|p| p.to_string_lossy().replace('\\', "/")),
        "started_at": i.view.started_at,
        "published": i.view.is_published(),
        "cleanup_stuck": i.view.cleanup_stuck,
        "last_exit": { "line": i.view.last_exit_line, "code": i.view.last_exit_code },
        "queue": i.queue,
        "definition": i.definition,
    })
}

/// The migration's outcome as one object (section 6.3): `created` with the backup folder it wrote,
/// `already_exists` when `default.json` was there (the whole idempotency test), or `skipped` with the
/// reason nothing was migrated — a normal outcome, not an error.
fn migration_json(outcome: &crate::instances::MigrationOutcome) -> Value {
    match outcome {
        crate::instances::MigrationOutcome::Created { instance, backup_dir, notes } => json!({
            "schema": crate::instances::SCHEMA,
            "created": true,
            "alias": instance.alias,
            "state": "stopped",
            "backup_dir": backup_dir.to_string_lossy().replace('\\', "/"),
            "notes": notes,
            "reason": Value::Null,
        }),
        crate::instances::MigrationOutcome::AlreadyExists { alias } => json!({
            "schema": crate::instances::SCHEMA,
            "created": false,
            "alias": alias,
            "state": Value::Null,
            "backup_dir": Value::Null,
            "notes": Vec::<String>::new(),
            "reason": format!("instances/{alias}.json already exists: the migration is idempotent and wrote nothing"),
        }),
        crate::instances::MigrationOutcome::Skipped { reason } => json!({
            "schema": crate::instances::SCHEMA,
            "created": false,
            "alias": Value::Null,
            "state": Value::Null,
            "backup_dir": Value::Null,
            "notes": Vec::<String>::new(),
            "reason": reason,
        }),
    }
}

/// `POST /plinth/v1/instances/<alias>/start` (section 4.6): idempotent when it already runs, and
/// never prepared by the gateway itself — the host's [`InstanceLauncher`] turns the definition into
/// a launch and the registry's runner starts it. The answer is the instance's state after the
/// publish gate, so a caller that reads `running` can send a request at once.
async fn start_instance(st: &Arc<GwState>, registry: &InstanceRegistry, alias: &str) -> std::result::Result<Value, ManageError> {
    let Some(inst) = registry.get(alias).await else {
        return Err(ManageError::new(404, Code::InstanceUnknown, format!("there is no instance called {alias:?}")).with("alias", alias));
    };
    if inst.view.is_published() {
        // Section 4.6: starting one that already runs answers 200 with the state; nothing is started twice.
        return Ok(instance_json(&inst));
    }
    let launcher = { st.launcher.read().unwrap().clone() };
    let Some(launcher) = launcher else {
        return Err(ManageError::new(
            501,
            Code::NotImplementedHere,
            "starting an instance is not available in this mode: the program hosting the gateway did not attach an instance launcher".to_string(),
        ).with("what", "starting an instance"));
    };
    let launch = launcher.prepare(&inst.definition).await?;
    let outcome = launch.start_for(registry, &inst.definition).await?;
    if !outcome.published {
        let detail = outcome.error.as_ref().map(|f| f.detail().to_string()).unwrap_or_default();
        return Err(ManageError::new(503, Code::InstanceFailed, format!("instance {:?} did not publish; nothing is listening for it", inst.definition.alias)).with("alias", inst.definition.alias).with("detail", detail));
    }
    match registry.get(&inst.definition.alias).await {
        Some(now) => Ok(instance_json(&now)),
        None => Ok(json!({"alias": inst.definition.alias, "state": "running", "port": outcome.port})),
    }
}

/// `POST /plinth/v1/instances/<alias>/stop` (section 4.6): waits for the runner's cleanup, like
/// `Supervisor::stop`, and answers the state afterwards. Stopping one that is already stopped is
/// not an error; an alias nothing declares is `404 instance_unknown`.
async fn stop_instance(registry: &InstanceRegistry, alias: &str) -> std::result::Result<Value, ManageError> {
    stop_for_action(registry, alias, false).await
}

async fn stop_for_action(registry: &InstanceRegistry, alias: &str, restart: bool) -> std::result::Result<Value, ManageError> {
    let outcome = if restart { registry.stop_for_restart(alias).await? } else { registry.stop(alias).await? };
    if let Some(f) = &outcome.error {
        return Err(f.manage_error());
    }
    match registry.get(alias).await {
        Some(now) => Ok(instance_json(&now)),
        None => Ok(json!({"alias": alias, "state": "stopped"})),
    }
}

/// `GET /plinth/v1/instances/<alias>/logs?lines=80` (section 4.6): the tail of the record's
/// `last_run.run_dir`, read by the supervisor's own reader (`stderr.log` then `stdout.log`).
async fn logs_instance(registry: &InstanceRegistry, alias: &str, lines: usize) -> std::result::Result<Value, ManageError> {
    let Some(inst) = registry.get(alias).await else {
        return Err(ManageError::new(404, Code::InstanceUnknown, format!("there is no instance called {alias:?}")).with("alias", alias));
    };
    let run_dir = inst.definition.last_run.as_ref().map(|lr| registry.library().root().join(&lr.run_dir));
    let tail = match &run_dir {
        Some(dir) => crate::supervisor::log_tail(dir, lines),
        None => String::new(),
    };
    Ok(json!({
        "schema": crate::instances::SCHEMA,
        "alias": inst.definition.alias,
        "run_dir": run_dir.as_ref().map(|p| p.to_string_lossy().replace('\\', "/")),
        "lines": lines,
        "tail": tail,
    }))
}

/// The 400 of a create body that is not an instance definition (section 4.6: `400
/// instance_invalid` for a bad alias, an unresolvable model id or an unknown field). The record is
/// read exactly as the store reads it, so a field this version does not know is reported here
/// rather than dropped. `created_at`/`updated_at` are the server's (now, when the body omits them),
/// and `port`/`last_run`/`last_exit` are diagnostics the server owns: a create body cannot claim them.
fn instance_from_body(bytes: &[u8]) -> std::result::Result<Instance, String> {
    let mut v: Value = serde_json::from_slice(bytes).map_err(|e| format!("the request body is not valid JSON: {e}"))?;
    let Some(obj) = v.as_object_mut() else {
        return Err("the request body must be one instance record".to_string());
    };
    let now = utc_iso(SystemTime::now());
    obj.entry("created_at").or_insert_with(|| json!(now));
    obj.entry("updated_at").or_insert_with(|| json!(now));
    obj.remove("port");
    obj.remove("last_run");
    obj.remove("last_exit");
    serde_json::from_value::<Instance>(v).map_err(|e| e.to_string())
}

fn invalid_definition(detail: String) -> ManageError {
    ManageError::new(400, Code::InstanceInvalid, format!("this is not an instance definition this version accepts: {detail}")).with("detail", detail)
}

/// True when either key is not the one the gateway had: live `/admin` sessions then proved a key that no longer works.
fn keys_changed(old: &SecurityConfig, new: &SecurityConfig) -> bool {
    old.access_key != new.access_key || old.management_key != new.management_key
}

/// The settings the `/admin` page may edit: what the program behind the gateway offers, masked, plus the gateway's own
/// live facts (port, LAN state, addresses), which the page shows beside them and which no settings file decides.
fn settings_view(st: &Arc<GwState>) -> Value {
    let hook = st.admin.read().unwrap().clone();
    let program = match hook.as_ref() {
        Some(h) => {
            let s = h.settings();
            if s.is_null() {
                h.program_settings()
            } else {
                s
            }
        }
        None => Value::Null,
    };
    compose_settings_view(st, program, hook.is_some())
}

/// The same view as [`settings_view`], around a program answer that is already here (the one `set_settings` returned, so
/// a save answers exactly what a reload would).
fn compose_settings_view(st: &Arc<GwState>, program: Value, attached: bool) -> Value {
    let mut program = program;
    admin_settings::sanitize(&mut program);
    let sec = st.security.read().unwrap().clone();
    let port = st.listen.read().unwrap().port();
    let lan: Vec<IpAddr> = crate::net::lan_ipv4_addresses().into_iter().map(|a| IpAddr::V4(a.ip)).filter(|ip| security::is_private_lan(*ip)).collect();
    json!({
        // True only when the program behind the gateway can write settings; the page then offers the form.
        "editable": attached && !program.is_null(),
        "program": program,
        "gateway": {
            "version": env!("CARGO_PKG_VERSION"),
            "port": port,
            "listen": st.listen.read().unwrap().to_string(),
        },
        "lan": {
            "enabled": sec.remote,
            "require_key": sec.remote && sec.lan_require_key,
            "management_remote": sec.remote && sec.management_remote,
            "port": port,
            "management_key_set": sec.management_key.is_some(),
            "access_key_set": sec.access_key.is_some(),
        },
        "addresses": {
            "lan": lan.iter().map(|ip| ip.to_string()).collect::<Vec<_>>(),
            "admin_urls": lan.iter().map(|ip| format!("http://{ip}:{port}/admin")).collect::<Vec<_>>(),
        },
        "session": { "idle_timeout_secs": st.sessions.timings().0.as_secs(), "sessions": st.sessions.len() },
    })
}

async fn management(st: &Arc<GwState>, mut g: LogGuard, method: &Method, path: &str, query: &str, body: Body, max_body: usize, admitted: Option<security::Auth>, from_this_pc: bool) -> Response {
    let sub = path.strip_prefix("/plinth/v1").unwrap_or("").trim_end_matches('/');
    // The instance definitions and lifecycle (docs/instances-v1.md section 4.6). Handled before the
    // model manager because these routes drive the registry, never the old single backend; a gateway
    // with no registry answers them as 0.1.7 did (no such route).
    if let Some(rest) = sub.strip_prefix("/instances") {
        return instances_management(st, &mut g, &method, path, rest, query, body, max_body).await;
    }
    let mg = st.management.read().unwrap().clone();
    let svc = st.metrics.read().unwrap().clone();
    let unavailable = |g: &mut LogGuard, what: &str| {
        openai_error(501, Coded::new(Code::NotImplementedHere).with("what", what), &format!("{what} is not available in this mode"), "not_implemented", g)
    };
    match (method.as_str(), sub) {
        ("GET", "") | ("GET", "/status") => {
            st.sessions.sweep(Instant::now());
            let registry = { st.registry.read().unwrap().clone() };
            // In multi-backend mode the status view gains `instances` and keeps `model` (the
            // metrics status of `default`), so the 0.1.7 Settings page shows what it showed.
            let instances = match registry {
                Some(reg) => Some(reg.list().await.iter().map(instance_status_json).collect()),
                None => None,
            };
            let gpu = gpu_view(st, svc.as_ref()).await;
            let out = status_view(st, svc.as_ref(), mg.as_deref(), instances, gpu);
            json_response(200, out, &mut g)
        }
        // What the /admin page needs about the listener, its addresses, its clients and the program behind it.
        ("GET", "/net") => json_response(200, net_view(st, admitted, from_this_pc), &mut g),
        ("POST", "/net") => {
            let bytes = match axum::body::to_bytes(body, max_body).await {
                Ok(b) => b,
                Err(_) => return openai_error(413, Coded::new(Code::RequestTooLarge), "the request is too large", "request_too_large", &mut g),
            };
            #[derive(serde::Deserialize)]
            struct Ask { enabled: bool, #[serde(default)] require_key: bool }
            let ask: Ask = match serde_json::from_slice(&bytes) {
                Ok(a) => a,
                Err(e) => return openai_error(400, Coded::new(Code::InvalidJson).with("detail", e.to_string()), &format!("the request body is not valid JSON: {e}"), "invalid_request", &mut g),
            };
            let Some(hook) = st.admin.read().unwrap().clone() else {
                return openai_error(501, Coded::new(Code::NotImplementedHere).with("what", "switching the LAN mode from the admin page"), "switching the LAN mode from the admin page is not available in this mode; use the Plinth app", "not_implemented", &mut g);
            };
            let actor = admitted.map(security::Auth::as_str).unwrap_or("none");
            match hook.set_lan(ask.enabled, ask.require_key).await {
                Ok(v) => {
                    st.audit.record(session::Entry { action: "lan", model: None, remote: g.entry.client, actor, ok: true, detail: Some(if ask.enabled { "on" } else { "off" }) });
                    json_response(200, v, &mut g)
                }
                Err(e) => {
                    st.audit.record(session::Entry { action: "lan", model: None, remote: g.entry.client, actor, ok: false, detail: Some("refused") });
                    openai_error(400, Coded::new(Code::SettingsInvalid).with("detail", e.clone()), &e, "invalid_request", &mut g)
                }
            }
        }
        // The editable settings of the program behind the gateway (0.1.8). Secrets leave only masked (see
        // `admin_settings::sanitize`), and a patch is validated here before the program sees it.
        ("GET", "/admin/settings") => json_response(200, settings_view(st), &mut g),
        ("POST", "/admin/settings") => {
            let bytes = match axum::body::to_bytes(body, max_body).await {
                Ok(b) => b,
                Err(_) => return openai_error(413, Coded::new(Code::RequestTooLarge), "the request is too large", "request_too_large", &mut g),
            };
            let body: Value = match serde_json::from_slice(&bytes) {
                Ok(v) => v,
                Err(e) => return openai_error(400, Coded::new(Code::InvalidJson).with("detail", e.to_string()), &format!("the request body is not valid JSON: {e}"), "invalid_request", &mut g),
            };
            let actor = admitted.map(security::Auth::as_str).unwrap_or("none");
            let patch = match admin_settings::validate_patch(&body) {
                Ok(p) => p,
                Err(e) => {
                    st.audit.record(session::Entry { action: "settings", model: None, remote: g.entry.client, actor, ok: false, detail: Some(e.field) });
                    return json_response(400, e.json(), &mut g);
                }
            };
            let Some(hook) = st.admin.read().unwrap().clone() else {
                return openai_error(501, Coded::new(Code::NotImplementedHere).with("what", "changing the settings from the admin page"), "changing the settings from the admin page is not available in this mode; use the Plinth app", "not_implemented", &mut g);
            };
            // A new access key or management key invalidates every browser at once: a live session proved the old key,
            // so it must not keep management rights for a key that no longer works (0.1.9). External API clients simply
            // get 401 with the old key on their next request; nothing overlaps.
            let key_changed = {
                let sec = st.security.read().unwrap();
                let new_access = patch.pointer("/secrets/access_key").and_then(Value::as_str).filter(|k| !k.is_empty());
                let new_mgmt = patch.pointer("/secrets/management_key").and_then(Value::as_str).filter(|k| !k.is_empty());
                if new_mgmt.is_some_and(|k| sec.management_key.as_deref() == Some(k)) {
                    let e = admin_settings::PatchError {
                        field: "secrets.management_key",
                        why: "choose a different management key",
                    };
                    return json_response(400, e.json(), &mut g);
                }
                if new_mgmt.is_some_and(|k| sec.access_key.as_deref() == Some(k) || new_access == Some(k))
                    || new_access.is_some_and(|k| sec.management_key.as_deref() == Some(k))
                {
                    let e = admin_settings::PatchError {
                        field: "secrets.management_key",
                        why: "management and access keys must be different",
                    };
                    return json_response(400, e.json(), &mut g);
                }
                new_access.is_some_and(|k| sec.access_key.as_deref() != Some(k))
                    || new_mgmt.is_some_and(|k| sec.management_key.as_deref() != Some(k))
            };
            match hook.set_settings(patch).await {
                Ok(v) => {
                    let v = compose_settings_view(st, v, true);
                    if key_changed {
                        st.sessions.clear();
                    }
                    st.audit.record(session::Entry { action: "settings", model: None, remote: g.entry.client, actor, ok: true, detail: None });
                    json_response(200, v, &mut g)
                }
                Err(e) => {
                    st.audit.record(session::Entry { action: "settings", model: None, remote: g.entry.client, actor, ok: false, detail: Some("refused") });
                    openai_error(400, Coded::new(Code::SettingsInvalid).with("detail", e.clone()), &e, "invalid_request", &mut g)
                }
            }
        }
        // The engines and their builds, and the actions that install or roll one back. The program behind the gateway
        // does the work; the page shows the versions and the state it reports.
        ("GET", "/admin/engines") => {
            let hook = st.admin.read().unwrap().clone();
            let mut engines = hook.as_ref().map(|h| h.engines()).unwrap_or(Value::Null);
            admin_settings::sanitize(&mut engines);
            json_response(200, json!({ "editable": hook.is_some() && !engines.is_null(), "engines": engines }), &mut g)
        }
        ("POST", "/admin/engines") => {
            let bytes = match axum::body::to_bytes(body, max_body).await {
                Ok(b) => b,
                Err(_) => return openai_error(413, Coded::new(Code::RequestTooLarge), "the request is too large", "request_too_large", &mut g),
            };
            #[derive(serde::Deserialize)]
            struct Ask {
                #[serde(default, alias = "engine")]
                id: String,
                action: String,
                #[serde(default)]
                confirm: bool,
            }
            let ask: Ask = match serde_json::from_slice(&bytes) {
                Ok(a) => a,
                Err(e) => return openai_error(400, Coded::new(Code::InvalidJson).with("detail", e.to_string()), &format!("the request body is not valid JSON: {e}"), "invalid_request", &mut g),
            };
            let actor = admitted.map(security::Auth::as_str).unwrap_or("none");
            if !admin_settings::ENGINES.contains(&ask.id.as_str()) {
                st.audit.record(session::Entry { action: "engine", model: None, remote: g.entry.client, actor, ok: false, detail: Some("unknown_engine") });
                return openai_error(400, Coded::new(Code::InvalidEngine).with("detail", ask.id.clone()), "that is not an engine this program knows", "invalid_request", &mut g);
            }
            if !matches!(ask.action.as_str(), "check" | "update" | "rollback") {
                st.audit.record(session::Entry { action: "engine", model: None, remote: g.entry.client, actor, ok: false, detail: Some("unknown_action") });
                return openai_error(400, Coded::new(Code::InvalidRequest).with("detail", ask.action.clone()), "the action must be check, update or rollback", "invalid_request", &mut g);
            }
            let Some(hook) = st.admin.read().unwrap().clone() else {
                return openai_error(501, Coded::new(Code::NotImplementedHere).with("what", "engine updates from the admin page"), "engine updates cannot be started from the admin page in this program", "not_implemented", &mut g);
            };
            match hook.engine_action(&ask.id, &ask.action, ask.confirm).await {
                Ok(v) => {
                    st.audit.record(session::Entry { action: "engine", model: None, remote: g.entry.client, actor, ok: true, detail: Some(if ask.action == "update" { "engine_update" } else if ask.action == "rollback" { "engine_rollback" } else { "engine_check" }) });
                    json_response(200, v, &mut g)
                }
                Err(e) => {
                    st.audit.record(session::Entry { action: "engine", model: None, remote: g.entry.client, actor, ok: false, detail: Some("refused") });
                    openai_error(400, Coded::new(Code::EngineUnavailable).with("detail", e.clone()), &e, "invalid_request", &mut g)
                }
            }
        }
        // Every action the page took, newest first: time, action, model, remote address and how it was admitted.
        ("GET", "/admin/audit") => {
            let n = query_param(query, "limit").and_then(|v| v.parse::<usize>().ok()).unwrap_or(100).min(session::MAX_AUDIT);
            json_response(200, json!({ "entries": st.audit.recent(n), "count": st.audit.len() }), &mut g)
        }
        ("GET", "/models") => match mg {
            Some(m) => match m.list_models().await {
                Ok(list) => json_response(200, json!({"object": "list", "data": list}), &mut g),
                Err(e) => manage_error(&mut g, e),
            },
            None => unavailable(&mut g, "listing the library"),
        },
        ("POST", "/models/load") => {
            // Section 6.4: with a registry attached these two routes keep their 0.1.7 request and
            // answer shapes and drive the `default` instance. A library with no `default` answers
            // exactly as 0.1.7 did with nothing running, so no old client can notice.
            let registry = { st.registry.read().unwrap().clone() };
            if let Some(registry) = registry {
                return legacy_load(st, &registry, &mut g, body, max_body).await;
            }
            let Some(m) = mg else { return unavailable(&mut g, "loading models") };
            let bytes = match axum::body::to_bytes(body, max_body).await {
                Ok(b) => b,
                Err(_) => return openai_error(413, Coded::new(Code::RequestTooLarge), "the request is too large", "request_too_large", &mut g),
            };
            let req: crate::manage::LoadRequest = match serde_json::from_slice(&bytes) {
                Ok(r) => r,
                Err(e) => {
                    return openai_error(400, Coded::new(Code::InvalidLoadRequest).with("detail", e.to_string()), &format!("the request body is not a valid load request: {e}"), "invalid_request", &mut g)
                }
            };
            g.entry.model = Some(req.model.clone());
            let actor = admitted.map(security::Auth::as_str).unwrap_or("none");
            let model = req.model.clone();
            let engine = req.engine.clone();
            let outcome = m.load(req).await;
            st.audit.record(session::Entry {
                action: "model_load",
                model: Some(&model),
                remote: g.entry.client,
                actor,
                ok: outcome.is_ok(),
                detail: engine.as_deref(),
            });
            match outcome {
                Ok(o) => json_response(if o.ready { 200 } else { 202 }, json!(o), &mut g),
                Err(e) => manage_error(&mut g, e),
            }
        }
        ("POST", "/shutdown") => {
            if g.entry.remote {
                return openai_error(403, Coded::new(Code::LocalOnly), "requests must use a local address (127.0.0.1 or localhost)", "forbidden", &mut g);
            }
            let hook = st.shutdown_hook.read().unwrap().clone();
            match hook {
                Some(h) => {
                    h();
                    json_response(200, json!({"stopping": true}), &mut g)
                }
                None => unavailable(&mut g, "stopping the program"),
            }
        }
        ("POST", "/stop") => {
            let registry = { st.registry.read().unwrap().clone() };
            if let Some(registry) = registry {
                return legacy_stop(&registry, &mut g).await;
            }
            match mg {
                Some(m) => {
                    let actor = admitted.map(security::Auth::as_str).unwrap_or("none");
                    let rolling = st.backend.read().unwrap().as_ref().map(|b| b.alias.clone());
                    let out = m.stop().await;
                    st.audit.record(session::Entry { action: "model_stop", model: rolling.as_deref(), remote: g.entry.client, actor, ok: out.is_ok(), detail: None });
                    match out {
                        Ok(()) => json_response(200, json!({"stopped": true}), &mut g),
                        Err(e) => manage_error(&mut g, e),
                    }
                }
                None => unavailable(&mut g, "stopping the model"),
            }
        },
        ("GET", "/metrics") => match svc {
            Some(m) => json_response(200, json!({"sample": m.latest(), "model": m.model_status(), "status": m.status()}), &mut g),
            None => unavailable(&mut g, "metrics"),
        },
        ("GET", "/metrics/live") => match svc {
            Some(m) => {
                let live = m.live_requests();
                let decode_tps = live.iter().rev().find(|r| r.phase == metrics::LivePhase::Generating && r.decode_tps.is_some()).and_then(|r| r.decode_tps);
                json_response(200, json!({"requests": live, "decode_tps": decode_tps}), &mut g)
            }
            None => unavailable(&mut g, "metrics"),
        },
        ("GET", "/metrics/history") | ("GET", "/metrics/requests") => {
            let Some(m) = svc else { return unavailable(&mut g, "metrics") };
            let to = metrics::now_ms() + 1;
            let since = query_param(query, "since").unwrap_or("1h");
            let Some(dur) = metrics::parse_duration(since) else {
                return openai_error(400, Coded::new(Code::InvalidSince), "since must look like 30m, 1h, 7d", "invalid_request", &mut g);
            };
            let from = to - dur.as_millis() as i64;
            let bucket: metrics::Bucket = match query_param(query, "bucket").map(str::parse) {
                Some(Ok(b)) => b,
                Some(Err(e)) => return openai_error(400, Coded::new(Code::InvalidRequest).with("detail", e.clone()), &e, "invalid_request", &mut g),
                None => metrics::Bucket::Minute,
            };
            let tz = query_param(query, "tz_offset_minutes").and_then(|v| v.parse().ok()).unwrap_or(0);
            if sub.ends_with("requests") && query_param(query, "bucket").is_none() {
                let limit: usize = query_param(query, "limit").and_then(|v| v.parse().ok()).unwrap_or(200).min(5000);
                let mut r = m.query_requests(from, to);
                let skip = r.len().saturating_sub(limit);
                r.drain(..skip);
                json_response(200, json!({"requests": r}), &mut g)
            } else if sub.ends_with("requests") {
                json_response(200, json!({"bucket": bucket.as_str(), "requests": m.query_request_series(from, to, bucket, tz)}), &mut g)
            } else {
                json_response(200, json!({"bucket": bucket.as_str(), "samples": m.query_samples(from, to, bucket, tz)}), &mut g)
            }
        }
        _ => {
            // routes the manager answers itself (model settings, estimate, auto-load settings, speed test)
            let not_found = |g: &mut LogGuard| {
                openai_error(404, Coded::new(Code::RouteNotFound).with("method", method.as_str()).with("path", path), &format!("{method} {path} is not a Plinth management route"), "not_found", g)
            };
            let Some(m) = mg else { return not_found(&mut g) };
            let json_body: Option<Value> = if *method == Method::POST {
                let bytes = match axum::body::to_bytes(body, max_body).await {
                    Ok(b) => b,
                    Err(_) => return openai_error(413, Coded::new(Code::RequestTooLarge), "the request is too large", "request_too_large", &mut g),
                };
                if bytes.is_empty() {
                    None
                } else {
                    match serde_json::from_slice(&bytes) {
                        Ok(v) => Some(v),
                        Err(e) => {
                            return openai_error(400, Coded::new(Code::InvalidJson).with("detail", e.to_string()), &format!("the request body is not valid JSON: {e}"), "invalid_request", &mut g)
                        }
                    }
                }
            } else {
                None
            };
            match m.handle(method.as_str(), sub, query, json_body).await {
                Some(Ok((status, v))) => json_response(status, v, &mut g),
                Some(Err(e)) => manage_error(&mut g, e),
                None => not_found(&mut g),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn direct_model_listing_matches_the_normalized_request_only() {
        use reqwest::{ResponseBuilderExt, Url};

        let response = |target: &str, status: u16| {
            let raw = axum::http::Response::builder()
                .status(status)
                .url(Url::parse(target).unwrap())
                .body(r#"{"data":[{"id":"bge-reranker"}]}"#)
                .unwrap();
            reqwest::Response::from(raw)
        };
        let path = "/v1/models";
        let requested = "http://127.0.0.1:80/v1/models";
        let direct = response(requested, 200);
        assert_eq!(direct.url().as_str(), "http://127.0.0.1/v1/models");
        assert!(direct_model_listing(&Method::GET, path, requested, &direct), "{requested} -> {}", direct.url());

        let other = "http://127.0.0.1:8080/v1/models/";
        assert!(direct_model_listing(&Method::GET, "/v1/models/", other, &response(other, 200)));
        assert!(!direct_model_listing(&Method::POST, path, requested, &direct));
        assert!(!direct_model_listing(&Method::GET, path, requested, &response(requested, 302)));
        let query = "http://127.0.0.1:80/v1/models?extra=1";
        assert!(!direct_model_listing(&Method::GET, "/v1/models?extra=1", query, &response(query, 200)));
        for redirected in [
            "https://127.0.0.1/v1/models",
            "http://localhost/v1/models",
            "http://127.0.0.1:8080/v1/models",
            "http://127.0.0.1/v1/models/",
            "http://127.0.0.1/v1/models?extra=1",
        ] {
            assert!(!direct_model_listing(&Method::GET, path, requested, &response(redirected, 200)), "{redirected}");
        }
    }

    fn row(id: &str, modalities: Value) -> Value {
        json!({ "id": id, "object": "model", "architecture": { "input_modalities": modalities } })
    }

    /// Issue #282: the listing's annotations come from **this** target's own row, found by identity — never from the
    /// first row of the engine's list, and never from a list that does not name the target or names it twice.
    #[test]
    fn the_listing_reads_the_targets_own_row_and_never_the_first_one() {
        let second = vec![row("other", json!(["text", "image"])), row("ours", json!(["text"]))];
        assert_eq!(target_row(&second, &["ours"]), Some(&second[1]), "the target is the second row");
        let reversed = vec![row("ours", json!(["text"])), row("other", json!(["text", "image"]))];
        assert_eq!(target_row(&reversed, &["ours"]), Some(&reversed[0]), "the same list the other way round");
        // no row is ours: the first row is not taken as ours
        let none = vec![row("other", json!(["text", "image"])), row("another", json!(["text", "image"]))];
        assert_eq!(target_row(&none, &["ours"]), None);
        // one row only, and it is not ours
        let single = vec![row("engine-name", json!(["text", "image"]))];
        assert_eq!(target_row(&single, &["ours"]), None);
        // two rows claim the target's name: ambiguous, so nothing is claimed
        let ambiguous = vec![row("ours", json!(["text", "image"])), row("OURS", json!(["text"]))];
        assert_eq!(target_row(&ambiguous, &["ours"]), None);
        // matched the way the routing map matches: trimmed and case-insensitive
        let spaced = vec![row("  OURS ", json!(["text", "image"]))];
        assert_eq!(target_row(&spaced, &["ours"]), Some(&spaced[0]));
        // either of the target's ids names its row
        let two = vec![row("alias", json!(["text"])), row("model-alias", json!(["text", "image"]))];
        assert_eq!(target_row(&two, &["alias", "model-alias"]), None, "two rows claiming two of its ids is ambiguous");
        assert_eq!(target_row(&two, &["model-alias"]), Some(&two[1]));
        // a row without an id, and an empty id list, are nobody's
        let noid = vec![json!({ "object": "model" }), row("ours", json!(["text"]))];
        assert_eq!(target_row(&noid, &["ours"]), Some(&noid[1]));
        assert_eq!(target_row(&noid, &[]), None);
    }

    /// And what the listing passes on is that row's own `architecture` object, unchanged; a row that has none adds none.
    #[test]
    fn the_architecture_passed_on_is_the_targets_own_and_nothing_else() {
        let data = vec![row("other", json!(["text", "image"])), json!({ "id": "ours", "object": "model" })];
        let r = target_row(&data, &["ours"]).expect("the target's own row");
        assert_eq!(r.get("architecture"), None, "an engine that states nothing adds nothing");
        let stated = vec![row("ours", json!(["text", "image"]))];
        let r = target_row(&stated, &["ours"]).expect("the target's own row");
        assert_eq!(r["architecture"]["input_modalities"], json!(["text", "image"]));
    }

    /// Regression for the lock-order deadlock between backend publication and publication-tagged
    /// clearing: both paths must take the backend and its generation tag in one order. Eight
    /// threads run a fixed number of swaps/clears; a blocked worker is reported instead of
    /// hanging the suite.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn concurrent_backend_publication_and_generation_clear_never_deadlock() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Barrier};
        use std::time::{Duration, Instant};
        let gw = Arc::new(Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), ..Default::default() }).await.unwrap());
        let finished = Arc::new(AtomicUsize::new(0));
        let barrier = Arc::new(Barrier::new(8));
        let backend = ActiveBackend { port: 45123, alias: "lock-order".into(), native_messages: false, engine: Some(EngineId::LlamaCpp) };
        let mut handles = Vec::new();
        for i in 0..8 {
            let gw = gw.clone();
            let finished = finished.clone();
            let barrier = barrier.clone();
            let backend = backend.clone();
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                for _ in 0..100_000 {
                    if i % 2 == 0 {
                        gw.set_backend_tagged(Some(backend.clone()), Some(1));
                    } else {
                        gw.clear_backend_if_generation(1);
                    }
                }
                finished.fetch_add(1, Ordering::SeqCst);
            }));
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && finished.load(Ordering::SeqCst) < 8 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let all_finished = finished.load(Ordering::SeqCst) == 8;
        if !all_finished {
            panic!("gateway backend publication and generation clear deadlocked ({} of 8 threads exited)", finished.load(Ordering::SeqCst));
        }
        for h in handles {
            h.join().expect("stress thread");
        }
    }
}
