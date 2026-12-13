//! Who may use the gateway (release plan item 9).
//!
//! * Default: nothing changes. The gateway listens on loopback and needs no key.
//! * **LAN mode** (`SecurityConfig::remote`): the gateway listens on `0.0.0.0` and accepts private LAN addresses.
//!   Without `lan_require_key` (the 0.1.7 default the owner chose) they need no key at all; non-private source
//!   addresses are refused either way, even when the socket is bound wide.
//! * **Key mode** (`lan_require_key`): every request from another device needs the access key, as
//!   `Authorization: Bearer <key>` or `x-api-key: <key>` (Anthropic clients). The key is compared in
//!   constant time. Requests from this PC are exempt only when `loopback_exempt` is set. That exemption is opt-in
//!   and default false; in key mode it also admits a same-origin management request from this PC as the `/admin`
//!   page's own (`Auth::Exempt`), so a local program that can send one may switch or stop the running model, or change
//!   settings, without the local token. No other device gets it, and the unsigned page's write controls stay disabled.
//! * Two classes of routes: **inference** (`/v1/...`, `/health`, `/plinth/status`) and
//!   **management** (`/plinth/v1/...`: list, load, switch and stop models, metrics). Management is not
//!   reachable from other devices unless `management_remote` is on, and then it needs its own key.
//! * Wrong keys are counted per client IP; past the limit the IP gets 429 for the rest of the minute.
//! * A live `/admin` session (the cookie the login route sets, see [`session`]) stands in for the key on the management
//!   routes, and only there. It is not a wrong key: a signed-in page's own polling neither uses up the failure count nor
//!   starts it over, and a limited address stays limited for its session too.
//!
//! Keys are never logged, never put in an error message and hidden from `Debug`.

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::http::{header, HeaderMap};
use plinth_runtime::settings::Settings;
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};

pub const LOCAL_MAX_BODY: usize = 64 << 20;
const WINDOW: Duration = Duration::from_secs(60);
const MAX_TRACKED_IPS: usize = 4096;

#[derive(Clone)]
pub struct SecurityConfig {
    /// LAN mode: the gateway is bound beyond loopback and accepts private LAN addresses.
    pub remote: bool,
    /// LAN mode wants the keys of 0.1.6. False (the 0.1.7 default) admits private LAN clients without one.
    pub lan_require_key: bool,
    pub access_key: Option<String>,
    /// Requests from this PC need no key even in remote mode.
    pub loopback_exempt: bool,
    /// Other devices may call the management API (with `management_key`).
    pub management_remote: bool,
    pub management_key: Option<String>,
    pub max_body_bytes: usize,
    pub auth_failures_per_minute: u32,
}

impl Default for SecurityConfig {
    fn default() -> Self {
        Self { remote: false, lan_require_key: true, access_key: None, loopback_exempt: false, management_remote: false, management_key: None, max_body_bytes: LOCAL_MAX_BODY, auth_failures_per_minute: 10 }
    }
}

impl std::fmt::Debug for SecurityConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecurityConfig")
            .field("remote", &self.remote)
            .field("lan_require_key", &self.lan_require_key)
            .field("access_key", &self.access_key.as_ref().map(|_| "<hidden>"))
            .field("loopback_exempt", &self.loopback_exempt)
            .field("management_remote", &self.management_remote)
            .field("management_key", &self.management_key.as_ref().map(|_| "<hidden>"))
            .field("max_body_bytes", &self.max_body_bytes)
            .field("auth_failures_per_minute", &self.auth_failures_per_minute)
            .finish()
    }
}

impl SecurityConfig {
    /// Remote mode with these keys and otherwise the safe defaults. The body limit is the settings default (64 MiB, so a
    /// remote client can send the image a local client can); a settings file overrides it.
    pub fn remote_with_key(access_key: impl Into<String>) -> Self {
        Self { remote: true, access_key: Some(access_key.into()), max_body_bytes: plinth_runtime::settings::DEFAULT_REMOTE_MAX_BODY_MIB as usize * (1 << 20), ..Self::default() }
    }

    /// Takes the gateway's security settings from the user's settings. Key mode fails when it is on without a key
    /// (the settings page must generate one first: `Settings::enable_lan` or `Settings::enable_remote`).
    ///
    /// No-key LAN mode keeps whatever keys are there (they are only used after the switch is turned on) and never
    /// fails for a missing one: that is the point of the mode.
    pub fn from_settings(s: &Settings) -> Result<Self> {
        let r = &s.remote;
        let c = Self {
            remote: r.enabled,
            lan_require_key: !r.enabled || s.lan.require_key,
            access_key: r.access_key.clone(),
            loopback_exempt: r.loopback_exempt,
            management_remote: r.management_remote,
            management_key: r.management_key.clone(),
            max_body_bytes: if r.enabled { r.max_body_mib as usize * (1 << 20) } else { LOCAL_MAX_BODY },
            auth_failures_per_minute: r.auth_failures_per_minute,
        };
        c.validate()?;
        Ok(c)
    }

    /// True when private LAN clients are admitted with no key at all (the convenience mode of 0.1.7).
    pub fn lan_without_key(&self) -> bool {
        self.remote && !self.lan_require_key
    }

    /// Whether a management read (status, net, models, audit) from `peer` is admitted with neither a key nor an `/admin`
    /// session: this PC on a local-only gateway, every admitted client in the no-key LAN mode, or this PC under
    /// `loopback_exempt`. It is the same admission [`decide`] gives a credential-free management request, without a key
    /// check, a session or a failure count; it says nothing about changing anything and never names a reason. The `/admin`
    /// session answer hands this one Boolean to the page, so an unsigned local page knows whether the read-only panel may
    /// load before a sign-in (in key mode without the exemption those reads would be refused and counted as wrong keys).
    pub fn reads_without_credentials(&self, peer: IpAddr) -> bool {
        let peer = peer.to_canonical();
        let here = peer.is_loopback();
        if !self.remote {
            // The socket is loopback only here; a foreign peer is refused before any read.
            return here;
        }
        if !here && !is_private_lan(peer) {
            // A public source is refused whatever any switch says.
            return false;
        }
        if !self.lan_require_key {
            // The no-key LAN mode: this PC and private LAN clients read freely.
            return true;
        }
        // Key mode: only this PC, and only with the exemption on.
        here && self.loopback_exempt
    }

    /// Key mode refuses to start without a key (and management over the network without its own).
    pub fn validate(&self) -> Result<()> {
        if self.remote && self.lan_require_key && self.access_key.as_deref().is_none_or(str::is_empty) {
            return Err(Error::Gateway("remote access is on with keys required but there is no access key; generate one first (it is created when the LAN mode is first turned on with keys)".into()));
        }
        if self.remote && self.lan_require_key && self.management_remote {
            match (&self.management_key, &self.access_key) {
                (None, _) => return Err(Error::Gateway("remote management is on but there is no management key".into())),
                (Some(m), Some(a)) if m == a => return Err(Error::Gateway("the management key must differ from the access key".into())),
                _ => {}
            }
        }
        if self.max_body_bytes == 0 || self.auth_failures_per_minute == 0 {
            return Err(Error::Gateway("body limit and failure limit must be above 0".into()));
        }
        Ok(())
    }
}

/// Which keys a route needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteClass {
    Inference,
    Management,
}

pub fn classify(path: &str) -> RouteClass {
    if path == "/plinth/v1" || path.starts_with("/plinth/v1/") {
        RouteClass::Management
    } else {
        RouteClass::Inference
    }
}

/// How the request was admitted, for the access log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Auth {
    /// Not in LAN mode: no key needed (loopback only).
    NotRequired,
    /// LAN mode without keys: a private address of the local network, admitted with no key.
    LanNoKey,
    /// The gateway's own `/admin` page: a same-origin request from a browser, allowed to change things without the
    /// local management proof (the page cannot be another site's, since the browser sends its real `Origin`).
    AdminPage,
    /// A logged-in `/admin` page (0.1.8): the server-side session cookie, with the session's CSRF token on every request
    /// that changes something. Only the management routes accept it, and it carries management rights.
    AdminSession,
    /// Remote mode, request from this PC, `loopback_exempt` is on.
    Exempt,
    /// A correct access key.
    Key,
    /// A correct management key, on a management route. Only this admission carries management rights
    /// (see [`Auth::is_management`]).
    ManagementKey,
    /// A request from this PC with a valid one-time proof that its sender knows the local management token (see
    /// `plinth_runtime::local_peer`). It stands in for every key on this PC, so the built-in clients never send a key to a
    /// local address, and carries the rights of the management key.
    LocalProof,
}

impl Auth {
    pub fn as_str(self) -> &'static str {
        match self {
            Auth::NotRequired => "not_required",
            Auth::LanNoKey => "lan_no_key",
            Auth::AdminPage => "admin_page",
            Auth::AdminSession => "admin_session",
            Auth::Exempt => "loopback_exempt",
            Auth::Key => "key",
            Auth::ManagementKey => "management_key",
            Auth::LocalProof => "local_proof",
        }
    }

    /// The request itself passed management authentication. What the global `management_remote` switch says
    /// does not matter here: a request that presented the ordinary access key never has management rights.
    pub fn is_management(self) -> bool {
        matches!(self, Auth::ManagementKey | Auth::LocalProof | Auth::LanNoKey | Auth::AdminPage | Auth::AdminSession)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Allow(Auth),
    /// 401: no key, or a wrong one.
    Unauthorized,
    /// 403: the route is not open to this client at all.
    Forbidden(&'static str),
    /// 429: too many wrong keys; try again in this many seconds.
    RateLimited(u64),
}

/// Constant-time comparison: both sides are hashed to 32 bytes and the digests are compared without
/// an early exit, so neither the length nor the matching prefix of the key leaks through timing.
pub fn keys_equal(a: &str, b: &str) -> bool {
    let (x, y) = (Sha256::digest(a.as_bytes()), Sha256::digest(b.as_bytes()));
    x.iter().zip(y.iter()).fold(0u8, |acc, (p, q)| acc | (p ^ q)) == 0
}

/// `Authorization: Bearer <key>` or `x-api-key: <key>`.
pub fn presented_key(h: &HeaderMap) -> Option<&str> {
    if let Some(v) = h.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()) {
        let v = v.trim();
        if v.len() > 7 && v[..7].eq_ignore_ascii_case("bearer ") {
            return Some(v[7..].trim());
        }
    }
    h.get("x-api-key").and_then(|v| v.to_str().ok()).map(str::trim)
}

/// The key is of the *other* class than the route needs. Reported only so the 401 can name the mistake: the decision stays
/// [`Decision::Unauthorized`] and the allow/deny rules do not change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WrongKeyRole {
    /// The management key on a chat (inference) route.
    ManagementKeyOnInference,
    /// The access key on a management route, while a separate management key is configured.
    AccessKeyOnManagement,
}

impl WrongKeyRole {
    /// The words of the 401. Fixed text: the presented key is never part of it.
    pub fn message(self) -> &'static str {
        match self {
            WrongKeyRole::ManagementKeyOnInference => "this is the management key, not the access key; chat clients (Open WebUI, Cherry Studio, ...) use the access key, and the management key only opens /plinth/v1 management routes",
            WrongKeyRole::AccessKeyOnManagement => "this is the access key; the management API (/plinth/v1) needs the management key",
        }
    }
}

/// `Some` when the presented key is the other class's key: the management key on an inference route, or the access key on a
/// management route while a management key is set. `None` for no key, a key that matches nothing, and the right key.
///
/// Callers use this only to pick the wording of a 401; it changes no decision, does not touch the failure limiter, and never
/// returns or logs the key. Comparisons use [`keys_equal`], like [`decide`].
pub fn wrong_key_role(cfg: &SecurityConfig, class: RouteClass, headers: &HeaderMap) -> Option<WrongKeyRole> {
    let key = presented_key(headers)?;
    match class {
        RouteClass::Inference => cfg.management_key.as_deref().filter(|m| keys_equal(key, m)).map(|_| WrongKeyRole::ManagementKeyOnInference),
        RouteClass::Management => {
            // without a separate management key the access key opens management on this PC, so there is no other class to name
            cfg.management_key.as_deref()?;
            cfg.access_key.as_deref().filter(|a| keys_equal(key, a)).map(|_| WrongKeyRole::AccessKeyOnManagement)
        }
    }
}

/// Wrong keys per client address in the last minute.
#[derive(Default)]
pub struct FailureLimiter {
    map: Mutex<HashMap<IpAddr, VecDeque<Instant>>>,
}

impl FailureLimiter {
    /// `Some(seconds to wait)` when `ip` has used up its failures.
    pub fn blocked(&self, ip: IpAddr, max: u32, now: Instant) -> Option<u64> {
        let mut m = self.map.lock().unwrap();
        let q = m.get_mut(&ip)?;
        while q.front().is_some_and(|t| now.duration_since(*t) >= WINDOW) {
            q.pop_front();
        }
        if q.is_empty() {
            m.remove(&ip);
            return None;
        }
        if q.len() as u32 >= max {
            let oldest = *q.front().unwrap();
            return Some((WINDOW.saturating_sub(now.duration_since(oldest))).as_secs().max(1));
        }
        None
    }

    pub fn record_failure(&self, ip: IpAddr, now: Instant) {
        let mut m = self.map.lock().unwrap();
        if m.len() >= MAX_TRACKED_IPS && !m.contains_key(&ip) {
            m.retain(|_, q| q.back().is_some_and(|t| now.duration_since(*t) < WINDOW));
            if m.len() >= MAX_TRACKED_IPS {
                return; // under a flood from thousands of addresses, new ones are not tracked (memory stays bounded)
            }
        }
        let q = m.entry(ip).or_default();
        q.push_back(now);
        while q.len() > 1000 {
            q.pop_front();
        }
    }
}

/// True for an address of a private local network: 10/8, 172.16/12, 192.168/16, IPv6 ULA (`fc00::/7`) and link-local
/// (`fe80::/10`). Loopback is not "private LAN" here; it is handled on its own. A request from anywhere else is refused
/// even when the socket is bound to `0.0.0.0`, so the machine is not opened to the internet by accident.
pub fn is_private_lan(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            o[0] == 10 || (o[0] == 172 && (16..=31).contains(&o[1])) || (o[0] == 192 && o[1] == 168)
        }
        IpAddr::V6(v6) => {
            // ULA fc00::/7 and link-local fe80::/10; IPv4-mapped addresses became IPv4 above.
            (v6.segments()[0] & 0xfe00) == 0xfc00 || (v6.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

/// The access decision for one request. `peer` is the client address of the TCP connection. `admin_session` says the
/// request carried a live `/admin` session (the gateway checks the cookie itself): it stands in for the key on the
/// management routes, and on no other route.
pub fn decide(cfg: &SecurityConfig, limiter: &FailureLimiter, peer: IpAddr, class: RouteClass, headers: &HeaderMap, now: Instant, admin_session: bool) -> Decision {
    let peer = peer.to_canonical();
    let from_other_device = !peer.is_loopback();
    if !cfg.remote {
        // Not in LAN mode the socket is loopback only, so this is a request from this PC.
        return if from_other_device { Decision::Forbidden("remote_disabled") } else { Decision::Allow(Auth::NotRequired) };
    }
    // LAN mode: private addresses of the local network (and this PC) only. A public source gets 403 whatever keys say.
    if from_other_device && !is_private_lan(peer) {
        return Decision::Forbidden("public_address");
    }
    // No-key mode: private LAN clients need nothing, for inference and management alike. The admin page's own CSRF check
    // (Origin/Host against this PC's LAN addresses) is applied by the gateway, not here.
    if !cfg.lan_require_key {
        return Decision::Allow(if from_other_device { Auth::LanNoKey } else { Auth::NotRequired });
    }
    if class == RouteClass::Management && from_other_device && !cfg.management_remote {
        return Decision::Forbidden("management_remote_disabled");
    }
    if !from_other_device && cfg.loopback_exempt {
        return Decision::Allow(Auth::Exempt);
    }
    if let Some(wait) = limiter.blocked(peer, cfg.auth_failures_per_minute, now) {
        return Decision::RateLimited(wait);
    }
    let ok = match presented_key(headers) {
        // No key, but a live `/admin` session on a management route: the page proved the key when it signed in and no
        // longer has it. That is not a wrong key, so it neither uses up the failure count nor starts it over.
        None if admin_session && class == RouteClass::Management => Some(Auth::AdminSession),
        None => None,
        Some(k) => {
            // compare against every acceptable key, without stopping at the first match
            let mut hit = None;
            let access = cfg.access_key.as_deref();
            let mgmt = cfg.management_key.as_deref();
            match class {
                RouteClass::Inference => {
                    if access.is_some_and(|a| keys_equal(k, a)) {
                        hit = Some(Auth::Key);
                    }
                }
                RouteClass::Management => {
                    let by_mgmt = mgmt.is_some_and(|m| keys_equal(k, m));
                    // on this PC without a separate management key, the access key is enough
                    let by_access = mgmt.is_none() && !from_other_device && access.is_some_and(|a| keys_equal(k, a));
                    if by_mgmt {
                        hit = Some(Auth::ManagementKey);
                    } else if by_access {
                        hit = Some(Auth::Key);
                    }
                }
            }
            hit
        }
    };
    if let Some(auth) = ok {
        Decision::Allow(auth)
    } else {
        limiter.record_failure(peer, now);
        Decision::Unauthorized
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    const KEY: &str = "k3y-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const MKEY: &str = "m4n-bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const LAN: &str = "192.168.1.50";

    fn h(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut m = HeaderMap::new();
        for (k, v) in pairs {
            m.insert(axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(), HeaderValue::from_str(v).unwrap());
        }
        m
    }

    fn d(cfg: &SecurityConfig, lim: &FailureLimiter, ip: &str, class: RouteClass, hdr: &HeaderMap) -> Decision {
        decide(cfg, lim, ip.parse().unwrap(), class, hdr, Instant::now(), false)
    }

    /// [`decide`] for a request that carried a live `/admin` session.
    fn ds(cfg: &SecurityConfig, lim: &FailureLimiter, ip: &str, class: RouteClass, hdr: &HeaderMap) -> Decision {
        decide(cfg, lim, ip.parse().unwrap(), class, hdr, Instant::now(), true)
    }

    #[test]
    fn default_mode_needs_no_key_and_refuses_foreign_clients() {
        let (cfg, lim) = (SecurityConfig::default(), FailureLimiter::default());
        assert_eq!(d(&cfg, &lim, "127.0.0.1", RouteClass::Inference, &h(&[])), Decision::Allow(Auth::NotRequired));
        assert_eq!(d(&cfg, &lim, "127.0.0.1", RouteClass::Management, &h(&[])), Decision::Allow(Auth::NotRequired));
        assert_eq!(d(&cfg, &lim, "::ffff:127.0.0.1", RouteClass::Inference, &h(&[])), Decision::Allow(Auth::NotRequired), "IPv4-mapped loopback");
        assert!(matches!(d(&cfg, &lim, LAN, RouteClass::Inference, &h(&[])), Decision::Forbidden(_)));
    }

    #[test]
    fn remote_mode_needs_the_key_for_everyone_including_this_pc() {
        let cfg = SecurityConfig::remote_with_key(KEY);
        let lim = FailureLimiter::default();
        for ip in [LAN, "127.0.0.1"] {
            assert_eq!(d(&cfg, &lim, ip, RouteClass::Inference, &h(&[])), Decision::Unauthorized, "{ip} without key");
            assert_eq!(d(&cfg, &lim, ip, RouteClass::Inference, &h(&[("authorization", "Bearer nope")])), Decision::Unauthorized);
            assert_eq!(d(&cfg, &lim, ip, RouteClass::Inference, &h(&[("authorization", &format!("Bearer {KEY}"))])), Decision::Allow(Auth::Key));
            assert_eq!(d(&cfg, &lim, ip, RouteClass::Inference, &h(&[("authorization", &format!("bearer  {KEY}"))])), Decision::Allow(Auth::Key), "scheme is case-insensitive");
            assert_eq!(d(&cfg, &lim, ip, RouteClass::Inference, &h(&[("x-api-key", KEY)])), Decision::Allow(Auth::Key), "Anthropic clients");
            assert_eq!(d(&cfg, &lim, ip, RouteClass::Inference, &h(&[("authorization", KEY)])), Decision::Unauthorized, "a bare key without Bearer is not accepted");
        }
    }

    #[test]
    fn loopback_exemption_is_a_separate_opt_in() {
        let mut cfg = SecurityConfig::remote_with_key(KEY);
        cfg.loopback_exempt = true;
        let lim = FailureLimiter::default();
        assert_eq!(d(&cfg, &lim, "127.0.0.1", RouteClass::Inference, &h(&[])), Decision::Allow(Auth::Exempt));
        assert_eq!(d(&cfg, &lim, LAN, RouteClass::Inference, &h(&[])), Decision::Unauthorized, "other devices still need it");
    }

    /// The read-only hint the `/admin` session answer carries is exactly the admission [`decide`] gives a credential-free
    /// management read from the same peer: true wherever that read is allowed, false wherever it would be refused (and,
    /// in key mode without the exemption, counted as a wrong key). It is false for every other device in key mode, also
    /// when this PC is exempt.
    #[test]
    fn the_read_only_hint_matches_the_management_read_admission_per_peer() {
        let local = SecurityConfig::default();
        let no_key = SecurityConfig { remote: true, lan_require_key: false, ..Default::default() };
        let keyed = SecurityConfig::remote_with_key(KEY);
        let exempt = SecurityConfig { loopback_exempt: true, ..SecurityConfig::remote_with_key(KEY) };
        for (cfg, case) in [(&local, "local-only"), (&no_key, "no-key LAN"), (&keyed, "key mode"), (&exempt, "loopback exemption")] {
            for peer in ["127.0.0.1", "::ffff:127.0.0.1", "::1", LAN, "8.8.8.8"] {
                let ip: IpAddr = peer.parse().unwrap();
                let lim = FailureLimiter::default();
                let admission = decide(cfg, &lim, ip, RouteClass::Management, &h(&[]), Instant::now(), false);
                let readable = matches!(admission, Decision::Allow(_));
                assert_eq!(cfg.reads_without_credentials(ip), readable, "{case}: {peer} -> {admission:?}");
                // an admission that is not allowed is a failure count for the peer: the page must never send that read
                assert!(!readable || lim.blocked(ip, cfg.auth_failures_per_minute, Instant::now()).is_none(), "{case}: {peer}");
            }
        }
        // the exemption is this PC's only: another device still needs the key and the hint says no
        assert!(exempt.reads_without_credentials("127.0.0.1".parse().unwrap()));
        assert!(!exempt.reads_without_credentials(LAN.parse::<IpAddr>().unwrap()));
        assert!(!exempt.reads_without_credentials("8.8.8.8".parse::<IpAddr>().unwrap()));
        // and the no-key LAN mode is the one that opens the reads to the private LAN
        assert!(no_key.reads_without_credentials(LAN.parse::<IpAddr>().unwrap()));
        assert!(!no_key.reads_without_credentials("8.8.8.8".parse::<IpAddr>().unwrap()));
        assert!(!keyed.reads_without_credentials(LAN.parse::<IpAddr>().unwrap()));
    }

    #[test]
    fn management_is_closed_to_other_devices_until_enabled_and_has_its_own_key() {
        let mut cfg = SecurityConfig::remote_with_key(KEY);
        let lim = FailureLimiter::default();
        let with = |k: &str| h(&[("authorization", &format!("Bearer {k}"))]);
        // not enabled: 403 even with the right inference key, and without counting as an auth failure
        assert_eq!(d(&cfg, &lim, LAN, RouteClass::Management, &with(KEY)), Decision::Forbidden("management_remote_disabled"));
        assert_eq!(d(&cfg, &lim, LAN, RouteClass::Management, &h(&[])), Decision::Forbidden("management_remote_disabled"));
        // this PC, no management key configured: the access key opens it
        assert_eq!(d(&cfg, &lim, "127.0.0.1", RouteClass::Management, &with(KEY)), Decision::Allow(Auth::Key));
        cfg.management_remote = true;
        cfg.management_key = Some(MKEY.into());
        assert_eq!(d(&cfg, &lim, LAN, RouteClass::Management, &with(KEY)), Decision::Unauthorized, "the inference key does not open management");
        assert_eq!(d(&cfg, &lim, LAN, RouteClass::Management, &with(MKEY)), Decision::Allow(Auth::ManagementKey));
        assert_eq!(d(&cfg, &lim, LAN, RouteClass::Inference, &with(MKEY)), Decision::Unauthorized, "and the management key does not open inference");
        assert_eq!(d(&cfg, &lim, "127.0.0.1", RouteClass::Management, &with(KEY)), Decision::Unauthorized, "with a management key set, only it works");
    }

    /// Which request carries management rights, whatever the global `management_remote` switch says.
    #[test]
    fn only_a_request_that_passed_management_auth_has_management_rights() {
        let lim = FailureLimiter::default();
        let with = |k: &str| h(&[("authorization", &format!("Bearer {k}"))]);
        for management_remote in [false, true] {
            let mut cfg = SecurityConfig::remote_with_key(KEY);
            cfg.management_remote = management_remote;
            cfg.management_key = Some(MKEY.into());
            // the access key, on the inference routes where auto-load and the model list live
            let by_access = d(&cfg, &lim, LAN, RouteClass::Inference, &with(KEY));
            assert_eq!(by_access, Decision::Allow(Auth::Key), "management_remote={management_remote}");
            assert!(!Auth::Key.is_management());
            // the management key does not even open them
            assert_eq!(d(&cfg, &lim, LAN, RouteClass::Inference, &with(MKEY)), Decision::Unauthorized);
            // on a management route the management key does carry the rights (when remote management is on)
            let by_mgmt = d(&cfg, &lim, LAN, RouteClass::Management, &with(MKEY));
            if management_remote {
                assert_eq!(by_mgmt, Decision::Allow(Auth::ManagementKey));
                assert!(Auth::ManagementKey.is_management());
            } else {
                assert_eq!(by_mgmt, Decision::Forbidden("management_remote_disabled"));
            }
        }
        for a in [Auth::NotRequired, Auth::Exempt, Auth::Key] {
            assert!(!a.is_management(), "{a:?}");
        }
    }

    /// The 401 can name the other class of key, but `decide` still says only `Unauthorized` and the allow/deny rules are the
    /// same as before (issue #121: a management key in a chat client must not look like a plain typo).
    #[test]
    fn the_other_class_of_key_is_named_but_changes_no_decision() {
        let mut cfg = SecurityConfig::remote_with_key(KEY);
        cfg.management_remote = true;
        cfg.management_key = Some(MKEY.into());
        let lim = FailureLimiter::default();
        let with = |k: &str| h(&[("authorization", &format!("Bearer {k}"))]);
        // the management key on a chat route: the mistake the issue reported, with either header style
        assert_eq!(wrong_key_role(&cfg, RouteClass::Inference, &with(MKEY)), Some(WrongKeyRole::ManagementKeyOnInference));
        assert_eq!(wrong_key_role(&cfg, RouteClass::Inference, &h(&[("x-api-key", MKEY)])), Some(WrongKeyRole::ManagementKeyOnInference));
        assert_eq!(d(&cfg, &lim, LAN, RouteClass::Inference, &with(MKEY)), Decision::Unauthorized);
        // the access key on the management route, only while a separate management key is set
        assert_eq!(wrong_key_role(&cfg, RouteClass::Management, &with(KEY)), Some(WrongKeyRole::AccessKeyOnManagement));
        assert_eq!(d(&cfg, &lim, LAN, RouteClass::Management, &with(KEY)), Decision::Unauthorized);
        // the right key for the route: no hint
        assert_eq!(wrong_key_role(&cfg, RouteClass::Inference, &with(KEY)), None);
        assert_eq!(wrong_key_role(&cfg, RouteClass::Management, &with(MKEY)), None);
        // a key that matches nothing and no key at all: no hint, the generic message
        for class in [RouteClass::Inference, RouteClass::Management] {
            assert_eq!(wrong_key_role(&cfg, class, &with("not-a-key")), None, "{class:?}");
            assert_eq!(wrong_key_role(&cfg, class, &h(&[])), None, "{class:?}");
        }
        // without a separate management key there is no other class to name: the access key opens management on this PC
        let mut access_only = SecurityConfig::remote_with_key(KEY);
        access_only.management_key = None;
        assert_eq!(wrong_key_role(&access_only, RouteClass::Management, &with(KEY)), None);
        assert_eq!(wrong_key_role(&access_only, RouteClass::Inference, &with(KEY)), None);
        assert_eq!(wrong_key_role(&access_only, RouteClass::Inference, &with(MKEY)), None);
        // each hint points at the interface the caller needs and never contains a key
        for (role, hint, other) in [
            (WrongKeyRole::ManagementKeyOnInference, "only opens /plinth/v1", MKEY),
            (WrongKeyRole::AccessKeyOnManagement, "the management API (/plinth/v1) needs", KEY),
        ] {
            let m = role.message();
            assert!(m.contains(hint), "{m}");
            assert!(!m.contains(other) && !m.contains(KEY) && !m.contains(MKEY), "{m}");
        }
    }

    #[test]
    fn wrong_keys_are_rate_limited_per_ip() {
        let cfg = SecurityConfig::remote_with_key(KEY);
        let lim = FailureLimiter::default();
        let t0 = Instant::now();
        let bad = h(&[("authorization", "Bearer wrong")]);
        let good = h(&[("authorization", &format!("Bearer {KEY}"))]);
        let lan: IpAddr = LAN.parse().unwrap();
        for i in 0..10 {
            assert_eq!(decide(&cfg, &lim, lan, RouteClass::Inference, &bad, t0 + Duration::from_secs(i), false), Decision::Unauthorized);
        }
        // the 11th attempt is limited, even with the right key
        match decide(&cfg, &lim, lan, RouteClass::Inference, &good, t0 + Duration::from_secs(11), false) {
            Decision::RateLimited(w) => assert!((1..=60).contains(&w)),
            o => panic!("{o:?}"),
        }
        // another address is not affected
        assert_eq!(decide(&cfg, &lim, "192.168.1.51".parse().unwrap(), RouteClass::Inference, &good, t0, false), Decision::Allow(Auth::Key));
        // a minute after the first failure the window has moved on
        assert_eq!(decide(&cfg, &lim, lan, RouteClass::Inference, &good, t0 + Duration::from_secs(61), false), Decision::Allow(Auth::Key));
    }

    /// A live `/admin` session stands in for the key on the management routes, and only there.
    #[test]
    fn a_live_session_opens_the_management_routes_and_only_them() {
        let mut cfg = SecurityConfig { management_key: Some(MKEY.into()), ..SecurityConfig::remote_with_key(KEY) };
        let lim = FailureLimiter::default();
        let with = |k: &str| h(&[("authorization", &format!("Bearer {k}"))]);
        // this PC, no key in the request: the session is the credential
        assert_eq!(ds(&cfg, &lim, "127.0.0.1", RouteClass::Management, &h(&[])), Decision::Allow(Auth::AdminSession));
        assert!(Auth::AdminSession.is_management());
        // it changes nothing about who may reach management: another device is refused until remote management is on ...
        assert_eq!(ds(&cfg, &lim, LAN, RouteClass::Management, &h(&[])), Decision::Forbidden("management_remote_disabled"));
        cfg.management_remote = true;
        assert_eq!(ds(&cfg, &lim, LAN, RouteClass::Management, &h(&[])), Decision::Allow(Auth::AdminSession));
        // ... a public source is refused before anything is looked at ...
        assert_eq!(ds(&cfg, &lim, "8.8.8.8", RouteClass::Management, &h(&[])), Decision::Forbidden("public_address"));
        // ... and the chat routes never take the cookie: there it is a missing key, counted like one
        let t0 = Instant::now();
        let lan: IpAddr = LAN.parse().unwrap();
        for i in 0..10 {
            assert_eq!(decide(&cfg, &lim, lan, RouteClass::Inference, &h(&[]), t0 + Duration::from_secs(i), true), Decision::Unauthorized, "{i}");
        }
        assert!(matches!(decide(&cfg, &lim, lan, RouteClass::Inference, &h(&[]), t0 + Duration::from_secs(11), true), Decision::RateLimited(_)));
        // on the management routes the access key beside the cookie is still the wrong class of key
        let lim = FailureLimiter::default();
        assert_eq!(ds(&cfg, &lim, LAN, RouteClass::Management, &with(KEY)), Decision::Unauthorized);
        // while the management key beside it is admitted as itself, as for a script
        assert_eq!(ds(&cfg, &lim, LAN, RouteClass::Management, &with(MKEY)), Decision::Allow(Auth::ManagementKey));
    }

    /// The session is not a wrong key, and it is not a correct one either: its requests neither use up the failure count
    /// nor start it over, and an address that is already limited stays limited for its session.
    #[test]
    fn a_sessions_requests_neither_use_up_nor_clear_the_failure_count() {
        let cfg = SecurityConfig::remote_with_key(KEY);
        let lim = FailureLimiter::default();
        let t0 = Instant::now();
        // a management route from this PC (another device would be refused before any key is looked at)
        let here: IpAddr = "127.0.0.1".parse().unwrap();
        let bad = h(&[("authorization", "Bearer wrong")]);
        let wrong = |t: u64| decide(&cfg, &lim, here, RouteClass::Inference, &bad, t0 + Duration::from_secs(t), false);
        let read = |t: u64| decide(&cfg, &lim, here, RouteClass::Management, &h(&[]), t0 + Duration::from_secs(t), true);
        for i in 0..9 {
            assert_eq!(wrong(i), Decision::Unauthorized);
        }
        // the page reads as often as it likes in between: every read is admitted ...
        for i in 0..50 {
            assert_eq!(read(i), Decision::Allow(Auth::AdminSession), "read {i}");
        }
        // ... and the count is still nine, so the tenth wrong key is only the tenth ...
        assert_eq!(wrong(55), Decision::Unauthorized);
        // ... the one after it is limited ...
        assert!(matches!(wrong(56), Decision::RateLimited(_)));
        // ... and the limit holds for the session of that address as for its right key
        assert!(matches!(read(57), Decision::RateLimited(_)), "a limited address stays limited, session or not");
        let good = h(&[("authorization", &format!("Bearer {KEY}"))]);
        assert!(matches!(decide(&cfg, &lim, here, RouteClass::Management, &good, t0 + Duration::from_secs(58), false), Decision::RateLimited(_)));
        // a minute after the first failures the window has moved on, for the session as for the key
        assert_eq!(read(70), Decision::Allow(Auth::AdminSession));
        assert_eq!(decide(&cfg, &lim, here, RouteClass::Inference, &good, t0 + Duration::from_secs(70), false), Decision::Allow(Auth::Key));
    }

    /// A wrong key presented beside the session cookie is counted like any other: the session does not make a wrong key
    /// right, and it does not hide one from the count.
    #[test]
    fn a_wrong_key_beside_a_session_is_still_counted() {
        let cfg = SecurityConfig::remote_with_key(KEY);
        let lim = FailureLimiter::default();
        let t0 = Instant::now();
        let here: IpAddr = "127.0.0.1".parse().unwrap();
        let bad = h(&[("authorization", "Bearer wrong")]);
        for i in 0..10 {
            assert_eq!(decide(&cfg, &lim, here, RouteClass::Management, &bad, t0 + Duration::from_secs(i), true), Decision::Unauthorized, "{i}");
        }
        assert!(matches!(decide(&cfg, &lim, here, RouteClass::Management, &h(&[]), t0 + Duration::from_secs(11), true), Decision::RateLimited(_)));
    }

    #[test]
    fn config_validation_and_secrets_stay_out_of_debug() {
        assert!(SecurityConfig { remote: true, ..Default::default() }.validate().is_err(), "remote without a key");
        assert!(SecurityConfig { remote: true, access_key: Some(String::new()), ..Default::default() }.validate().is_err());
        let mut c = SecurityConfig::remote_with_key(KEY);
        assert!(c.validate().is_ok());
        c.management_remote = true;
        assert!(c.validate().is_err(), "remote management needs its own key");
        c.management_key = Some(KEY.into());
        assert!(c.validate().is_err(), "and a different one");
        c.management_key = Some(MKEY.into());
        assert!(c.validate().is_ok());
        let dbg = format!("{c:?}");
        assert!(!dbg.contains(KEY) && !dbg.contains(MKEY));
        let mut s = plinth_runtime::Settings::default();
        assert!(SecurityConfig::from_settings(&s).is_ok());
        s.remote.enabled = true;
        s.lan.enabled = true;
        s.lan.require_key = true;
        assert!(SecurityConfig::from_settings(&s).is_err(), "key mode without a key refuses");
        s.enable_remote(None).unwrap();
        let c = SecurityConfig::from_settings(&s).unwrap();
        assert!(c.remote && c.access_key.is_some());
        // Row 73 of the limits audit: a remote client may send the image a local client can (64 MiB, from the settings default).
        assert_eq!(c.max_body_bytes, plinth_runtime::settings::DEFAULT_REMOTE_MAX_BODY_MIB as usize * (1 << 20));
        assert_eq!(c.max_body_bytes, 64 << 20);
    }

    /// The owner's 0.1.7 decision: with LAN mode on and no key required, a private LAN client needs nothing, on both
    /// route classes; a public source is refused even when the socket is bound wide; loopback always works.
    #[test]
    fn no_key_lan_mode_admits_private_addresses_and_refuses_the_public_internet() {
        let cfg = SecurityConfig { remote: true, lan_require_key: false, ..Default::default() };
        assert!(cfg.validate().is_ok(), "no key is not an error in no-key mode");
        let lim = FailureLimiter::default();
        for ip in ["127.0.0.1", "::1", "192.168.1.50", "192.168.0.2", "10.1.2.3", "172.16.5.6", "172.31.255.254", "fd00::1", "fe80::1"] {
            for class in [RouteClass::Inference, RouteClass::Management] {
                let want = if ip == "127.0.0.1" || ip == "::1" { Auth::NotRequired } else { Auth::LanNoKey };
                assert_eq!(d(&cfg, &lim, ip, class, &h(&[])), Decision::Allow(want), "{ip} {class:?}");
            }
        }
        for ip in ["8.8.8.8", "203.0.113.9", "172.32.0.1", "192.169.1.1", "11.0.0.1", "2001:4860:4860::8888"] {
            for class in [RouteClass::Inference, RouteClass::Management] {
                assert_eq!(d(&cfg, &lim, ip, class, &h(&[])), Decision::Forbidden("public_address"), "{ip} {class:?}");
            }
        }
        // a key that is there is not needed, and a wrong one does not matter either: no key mode ignores keys
        assert_eq!(d(&cfg, &lim, LAN, RouteClass::Inference, &h(&[("authorization", "Bearer wrong")])), Decision::Allow(Auth::LanNoKey));
        // the no-key admission carries management rights (the page and its warning are about exactly this)
        assert!(Auth::LanNoKey.is_management() && Auth::AdminPage.is_management());
    }

    /// Key mode: the 0.1.6 rules stay, and a public source is still refused before any key is looked at.
    #[test]
    fn key_mode_keeps_the_old_rules_and_still_refuses_public_sources() {
        let cfg = SecurityConfig { remote: true, lan_require_key: true, management_remote: true, management_key: Some(MKEY.into()), ..SecurityConfig::remote_with_key(KEY) };
        let lim = FailureLimiter::default();
        let with = |k: &str| h(&[("authorization", &format!("Bearer {k}"))]);
        assert_eq!(d(&cfg, &lim, LAN, RouteClass::Inference, &h(&[])), Decision::Unauthorized);
        assert_eq!(d(&cfg, &lim, LAN, RouteClass::Inference, &with(KEY)), Decision::Allow(Auth::Key));
        assert_eq!(d(&cfg, &lim, LAN, RouteClass::Management, &with(MKEY)), Decision::Allow(Auth::ManagementKey));
        assert_eq!(d(&cfg, &lim, "8.8.8.8", RouteClass::Inference, &with(KEY)), Decision::Forbidden("public_address"));
        // loopback in key mode: the key is required unless the exemption is on
        assert_eq!(d(&cfg, &lim, "127.0.0.1", RouteClass::Inference, &h(&[])), Decision::Unauthorized);
        let mut exempt = cfg.clone();
        exempt.loopback_exempt = true;
        assert_eq!(d(&exempt, &lim, "127.0.0.1", RouteClass::Inference, &h(&[])), Decision::Allow(Auth::Exempt));
    }

    #[test]
    fn private_ranges_match_the_three_blocks_the_owner_named() {
        for ip in ["10.0.0.1", "10.255.255.255", "172.16.0.1", "172.20.1.2", "172.31.0.9", "192.168.0.1", "192.168.255.255", "fd12:3456::1", "fe80::abcd"] {
            assert!(is_private_lan(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["127.0.0.1", "172.15.255.255", "172.32.0.0", "192.167.255.255", "192.169.0.0", "9.255.255.255", "11.0.0.0", "0.0.0.0", "255.255.255.255", "2001:db8::1", "::ffff:8.8.8.8"] {
            assert!(!is_private_lan(ip.parse().unwrap()), "{ip}");
        }
        // IPv4-mapped private addresses are seen as their IPv4 self
        assert!(is_private_lan("::ffff:192.168.1.5".parse().unwrap()));
    }

    /// A settings file from 0.1.6 (remote on, keys required) stays in key mode; the 0.1.7 switch defaults to no key.
    #[test]
    fn settings_coherence_between_lan_and_remote() {
        let mut old: plinth_runtime::Settings = serde_json::from_str(r#"{"remote": {"enabled": true, "listen": "0.0.0.0", "access_key": "old-key-0123456789abcdef"}}"#).unwrap();
        old.validate().unwrap();
        assert!(old.lan.enabled && old.lan.require_key, "{:?}", old.lan);
        assert_eq!(SecurityConfig::from_settings(&old).unwrap().lan_require_key, true);

        let mut fresh = plinth_runtime::Settings::default();
        assert!(fresh.enable_lan(true, false).unwrap().is_none(), "no-key mode needs no key to show");
        assert!(fresh.lan.enabled && !fresh.lan.require_key && fresh.remote.listen == "0.0.0.0");
        let c = SecurityConfig::from_settings(&fresh).unwrap();
        assert!(c.remote && !c.lan_require_key && c.lan_without_key());
        assert!(c.access_key.is_none(), "no key was generated for a mode that does not use one");

        // turning on key mode later generates one, and a `lan.key` written by hand moves into remote.access_key
        let key = fresh.enable_lan(true, true).unwrap().unwrap_or_default();
        assert_eq!(key.len(), 43);
        let mut by_hand: plinth_runtime::Settings = serde_json::from_str(r#"{"lan": {"enabled": true, "require_key": true, "key": "hand-written-key-0123456789"}}"#).unwrap();
        by_hand.validate().unwrap();
        assert_eq!(by_hand.remote.access_key.as_deref(), Some("hand-written-key-0123456789"));
        assert_eq!(by_hand.lan.key, None, "one copy, in remote.access_key, which the credential store keeps");

        // off: this PC only, and the keys stay for the next time
        let mut off = fresh.clone();
        off.enable_lan(false, false).unwrap();
        assert!(!off.lan.enabled && !off.remote.enabled && off.remote.listen == "127.0.0.1" && !off.remote.management_remote, "{:?}", off.lan);
        assert!(off.remote.access_key.is_some());
        assert!(!format!("{:?}", off.lan).contains("hand-written"), "Debug hides a lan key");
    }

    #[test]
    fn key_comparison_does_not_care_about_length_or_prefix() {
        assert!(keys_equal(KEY, KEY));
        assert!(!keys_equal(KEY, &KEY[..KEY.len() - 1]));
        assert!(!keys_equal(KEY, &format!("{KEY}x")));
        assert!(!keys_equal("", KEY));
        assert!(keys_equal("", ""));
    }

    #[test]
    fn classification() {
        assert_eq!(classify("/plinth/v1/models"), RouteClass::Management);
        assert_eq!(classify("/plinth/v1"), RouteClass::Management);
        assert_eq!(classify("/plinth/status"), RouteClass::Inference);
        assert_eq!(classify("/plinth/v10/x"), RouteClass::Inference);
        assert_eq!(classify("/v1/models"), RouteClass::Inference);
    }
}
