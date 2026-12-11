//! The unified local API: one fixed address in front of whichever engine is running.
//!
//! * `/v1/models`, `/v1/chat/completions`, `/v1/completions`, `/v1/embeddings` are proxied with
//!   streaming bodies (SSE passes through chunk by chunk, nothing is buffered).
//! * `/v1/messages` (Anthropic) is passed through when the engine has it and translated to chat
//!   completions otherwise ([`anthropic`]).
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
use crate::library::utc_iso;
use crate::manage::Management;
use crate::metrics::usage::{self, UsageTap};
use crate::metrics::{self, InFlight, MetricsService, RequestRecord, RequestResult};
use crate::thinking;
use crate::types::EngineId;

pub const DEFAULT_ADDR: &str = "127.0.0.1:17870";
/// Largest body of a management request (a model name and a few settings).
const MAX_MANAGEMENT_BODY: usize = 64 << 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessagesMode {
    /// Pass `/v1/messages` through when the engine supports it, else translate.
    Auto,
    /// Always translate to chat completions (used to test the translation on a native engine).
    Translate,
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
    pub fn clear_if_port(&self, port: u16) -> bool {
        let mut b = self.0.backend.write().unwrap();
        if b.as_ref().is_some_and(|a| a.port == port) {
            *b = None;
            true
        } else {
            false
        }
    }
}

struct GwState {
    backend: RwLock<Option<ActiveBackend>>,
    log: Mutex<Option<File>>,
    mode: AtomicU8,
    http: reqwest::Client,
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
    challenges: plinth_runtime::local_peer::Challenges,
    /// Inference requests being served now, and when the last one started or ended (for the idle timer).
    in_flight: AtomicU64,
    last_activity: Mutex<Instant>,
    /// Who has been asking, for the app's Settings and the `/admin` page: address, first and last request, count.
    clients: Mutex<HashMap<IpAddr, ClientInfo>>,
    /// The last access log lines, held in memory (50) so the page can show them without reading a file.
    recent: Mutex<VecDeque<String>>,
    /// See [`GatewayConfig::admin`].
    admin: RwLock<Option<Arc<dyn AdminActions>>>,
    /// Logged-in `/admin` pages (0.1.8): the cookie, the CSRF token, the timeouts.
    sessions: session::Sessions,
    /// Wrong management keys per client address, for the login route.
    login: session::LoginLimiter,
    /// What changed through the management API, newest last.
    audit: session::Audit,
    /// The cards and their memory, probed at most every ten seconds and only when the metrics service has no sample.
    gpu_cache: Mutex<Option<(Instant, Value)>>,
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
    /// Inference requests (the four POST routes) that have not finished.
    pub in_flight: u64,
    /// Time since the last such request started or finished.
    pub idle_for: Duration,
}

/// One accept loop: the address it holds, the signal that stops it, and its task.
struct Serving {
    addr: SocketAddr,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<()>,
}

pub struct Gateway {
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
            log: Mutex::new(None),
            mode: AtomicU8::new(cfg.messages_mode as u8),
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
            challenges: plinth_runtime::local_peer::Challenges::default(),
            in_flight: AtomicU64::new(0),
            last_activity: Mutex::new(Instant::now()),
            clients: Mutex::new(HashMap::new()),
            recent: Mutex::new(VecDeque::new()),
            admin: RwLock::new(cfg.admin.clone()),
            sessions: session::Sessions::default(),
            login: session::LoginLimiter::default(),
            audit: session::Audit::default(),
            gpu_cache: Mutex::new(None),
        });
        if let Some((idle, life)) = cfg.session_timings {
            state.sessions.set_timings(idle, life);
        }
        let app = Router::new().fallback(handle).with_state(state.clone());
        let serving = spawn_serving(listener, app.clone())?;
        let gw = Self { state, app, serving: Mutex::new(serving), draining: Mutex::new(Vec::new()), rebinding: tokio::sync::Mutex::new(()), closed: AtomicBool::new(false), bind_fault: Mutex::new(None) };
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
    pub fn set_security(&self, cfg: SecurityConfig) -> Result<()> {
        cfg.validate()?;
        if !cfg.remote && !self.addr().ip().is_loopback() {
            return Err(Error::Gateway("remote access cannot be switched off while the gateway listens on a non-loopback address; use rebind to move it to 127.0.0.1".into()));
        }
        *self.state.security.write().unwrap() = Arc::new(cfg);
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
        if listen == old_addr && self.is_listening() {
            *self.state.security.write().unwrap() = new_security;
            self.state.refuse_remote.store(false, Ordering::SeqCst);
            return Ok(old_addr);
        }
        // Keys first when the new settings are the stricter ones; the old listener stays fine under them.
        let stricter_first = new_security.remote;
        if stricter_first {
            *self.state.security.write().unwrap() = new_security.clone();
        }
        let restore = |gw: &Self| {
            if stricter_first {
                *gw.state.security.write().unwrap() = old_security.clone();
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
        *self.state.listen.write().unwrap() = new_addr;
        if !stricter_first {
            *self.state.security.write().unwrap() = new_security;
        }
        self.closed.store(false, Ordering::SeqCst);
        self.state.refuse_remote.store(false, Ordering::SeqCst);
        Ok(new_addr)
    }

    /// Tells the current accept loop to stop taking connections (it keeps serving open requests).
    fn stop_current(&self) {
        let mut s = self.serving.lock().unwrap();
        if let Some(tx) = s.stop.take() {
            let _ = tx.send(());
        }
    }
    /// Points the gateway at a (new) engine instance, or at nothing.
    pub fn set_backend(&self, b: Option<ActiveBackend>) {
        *self.state.backend.write().unwrap() = b;
    }

    /// A cheap handle that can detach a backend from another task, for example one that listens to
    /// supervisor events.
    pub fn backend_handle(&self) -> BackendHandle {
        BackendHandle(self.state.clone())
    }

    pub fn backend(&self) -> Option<ActiveBackend> {
        self.state.backend.read().unwrap().clone()
    }

    /// Requests in flight and the time since the last one. The idle unload of an auto-loaded model reads this.
    pub fn activity(&self) -> Activity {
        Activity { in_flight: self.state.in_flight.load(Ordering::Relaxed), idle_for: self.state.last_activity.lock().unwrap().elapsed() }
    }

    /// Counts as activity now (a model that just became ready, a speed test).
    pub fn touch_activity(&self) {
        *self.state.last_activity.lock().unwrap() = Instant::now();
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
        let Gateway { serving, draining, .. } = self;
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
    /// This request goes into the performance history (the four inference POST routes).
    record: bool,
    prompt_chars: u64,
    alias: Option<String>,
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
    fn start_recording(&mut self, prompt_chars: u64, backend: Option<&ActiveBackend>) {
        self.entry.record = true;
        self.st.in_flight.fetch_add(1, Ordering::Relaxed);
        *self.st.last_activity.lock().unwrap() = Instant::now();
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
        if !self.entry.record {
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
        if e.record {
            self.st.in_flight.fetch_sub(1, Ordering::Relaxed);
            *self.st.last_activity.lock().unwrap() = Instant::now();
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

/// Counts bytes and marks the log entry complete when the stream ends.
struct Guarded {
    inner: ByteStream,
    guard: Option<LogGuard>,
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
    g.entry.status = status.as_u16();
    let mut r = Response::new(Body::from_stream(Guarded { inner: stream, guard: Some(g) }));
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
    // A valid session cookie from `/admin` (checked here, used by the access decision below).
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
            if let Err(why) = st.challenges.check(&token, Some(proof), method.as_str(), &format!("{path}{query}"), &bytes, Instant::now()) {
                g.entry.auth = Some("failed");
                return openai_error(401, Coded::new(Code::LocalTokenRequired), &format!("this request needs proof that it comes from the Windows user who runs Plinth ({}); use the Plinth app or the plinth command of that user", why.reason()), "unauthorized", &mut g);
            }
            body = Body::from(bytes);
            g.entry.auth = Some(security::Auth::LocalProof.as_str());
            admitted = Some(security::Auth::LocalProof);
        }
    }

    // access control (a CORS preflight carries no credentials and gets no data)
    if method != Method::OPTIONS && admitted.is_none() {
        let decision = security::decide(&sec, &st.limiter, peer.ip(), class, &headers, Instant::now());
        match decision {
            Decision::Allow(a) if !a.is_management() && active_session.is_some() && class == RouteClass::Management => {
                // A logged-in `/admin` page is a management admission: the key was proved at login and is not in the browser
                // any more. The session's CSRF token is required below for anything that changes something.
                g.entry.auth = Some(security::Auth::AdminSession.as_str());
                admitted = Some(security::Auth::AdminSession);
            }
            Decision::Unauthorized if active_session.is_some() && class == RouteClass::Management => {
                // No key in the request, but a live session cookie: the same management admission.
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
            st.login.clear(peer);
            let Some((id, csrf)) = st.sessions.create(peer, now) else {
                g.entry.auth = Some("denied");
                return openai_error(503, Coded::new(Code::InternalError), "the system random number generator failed, so no session could be made", "internal_error", &mut g);
            };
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
    let mut backend = st.backend.read().unwrap().clone();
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
                    return models_listing(st, g, backend.as_ref(), extra).await;
                }
            }
            if backend.is_none() {
                return json_response(200, json!({"object": "list", "data": []}), &mut g);
            }
        }
        _ => {}
    }

    let is_post_api = method == Method::POST
        && matches!(path, "/v1/chat/completions" | "/v1/completions" | "/v1/embeddings" | "/v1/messages");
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
        g.start_recording(0, backend.as_ref());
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

    // Auto-load: the request names a model that is not the running one and that is allowed to start on request.
    if let (true, Some(mg), Some(name)) = (is_post_api, &mg, g.entry.model.clone()) {
        if backend.as_ref().is_none_or(|b| b.alias != name) {
            let ask = crate::autoload::AutoLoadAsk {
                model: name,
                remote: g.entry.remote,
                management_auth: admitted.is_some_and(|a| a.is_management()),
                embeddings: path == "/v1/embeddings",
                // This request is already counted (`start_recording` above); anything beyond it is another request, and
                // switching will not stop the running model under one of those (issue #240).
                others_in_flight: st.in_flight.load(Ordering::Relaxed).saturating_sub(1),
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
    proxy(st, g, &backend, &method, &format!("{path}{query}"), headers, body, messages).await
}

#[allow(clippy::too_many_arguments)]
/// `GET /v1/models` when models may start on request: what the engine lists (marked loaded) and the models that are
/// allowed to auto-load but not loaded yet.
async fn models_listing(st: &Arc<GwState>, mut g: LogGuard, backend: Option<&ActiveBackend>, extra: Vec<crate::autoload::ApiModel>) -> Response {
    let mut data: Vec<Value> = Vec::new();
    if let Some(b) = backend {
        let url = format!("http://127.0.0.1:{}/v1/models", b.port);
        if let Ok(r) = st.http.get(&url).timeout(Duration::from_secs(5)).send().await {
            if let Ok(v) = r.json::<Value>().await {
                if let Some(list) = v.get("data").and_then(Value::as_array) {
                    data = list.clone();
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

async fn proxy(
    st: &Arc<GwState>,
    mut g: LogGuard,
    backend: &ActiveBackend,
    method: &Method,
    path_and_query: &str,
    headers: &HeaderMap,
    body: Bytes,
    anthropic_errors: bool,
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
            let stream: ByteStream = Box::pin(up.bytes_stream().map(move |r| {
                if let (Ok(b), Some(t)) = (&r, &tap) {
                    t.lock().unwrap().push(b);
                }
                r.map_err(std::io::Error::other)
            }));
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
fn status_view(st: &Arc<GwState>, svc: Option<&MetricsService>, mg: Option<&dyn Management>, gpu: Value) -> Value {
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
    let mg = st.management.read().unwrap().clone();
    let svc = st.metrics.read().unwrap().clone();
    let unavailable = |g: &mut LogGuard, what: &str| {
        openai_error(501, Coded::new(Code::NotImplementedHere).with("what", what), &format!("{what} is not available in this mode"), "not_implemented", g)
    };
    match (method.as_str(), sub) {
        ("GET", "") | ("GET", "/status") => {
            st.sessions.sweep(Instant::now());
            let gpu = gpu_view(st, svc.as_ref()).await;
            let out = status_view(st, svc.as_ref(), mg.as_deref(), gpu);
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
            // A new management key invalidates every browser: whoever holds the old key must not keep a live session.
            let key_changed = patch.pointer("/secrets/management_key").and_then(Value::as_str).is_some_and(|k| !k.is_empty());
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
        ("POST", "/stop") => match mg {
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
