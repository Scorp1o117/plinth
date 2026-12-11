//! The `/admin` page's own login: a server-side session, a CSRF token, a login limiter and an audit log (0.1.8).
//!
//! The page no longer keeps a key anywhere in the browser. It sends the management key once to
//! `POST /plinth/v1/admin/login`; that answer carries an `HttpOnly` session cookie and a CSRF token (in the body, so a
//! script can read it). Every request that changes something sends the CSRF token back in `x-plinth-csrf`, so a page on
//! another site cannot drive the API with the browser's cookie (the gateway also refuses a foreign `Origin`; the token is
//! the second lock, and the one that holds when a browser sends no `Origin`).
//!
//! * Sessions live in this process only, in memory. A restart forgets them, which is what "log in again" should mean.
//! * The identifier is 32 random bytes from the operating system, base64url (43 characters), like the access key. It is
//!   compared in constant time, has an idle timeout and an absolute lifetime, and a new login sweeps the old ones.
//! * Wrong keys are counted per client address: past [`MAX_FAILURES`] in [`FAILURE_WINDOW`] the address is locked for
//!   [`LOCKOUT`]. A correct key clears the count. The key itself is never stored, never logged and never part of an error.
//! * [`Audit`] keeps one line per action (time, action, model, client address, how the caller was admitted), bounded in
//!   memory and served at `GET /plinth/v1/admin/audit`. It holds no key, no prompt and no answer.
//!
//! All of this is DOM-free and clock-injectable, so the tests run in microseconds.

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::http::{header, HeaderMap, HeaderValue};
use serde_json::{json, Value};

use crate::library::utc_iso;

/// The session cookie's name. `__Host-` is not used: the gateway is plain HTTP on a private network, and a `__Host-`
/// cookie is refused over HTTP by every browser.
pub const COOKIE: &str = "plinth_admin";
/// The header that carries the CSRF token on a request that changes something.
pub const CSRF_HEADER: &str = "x-plinth-csrf";
/// How long a session lasts without being used.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(2 * 60 * 60);
/// How long a session lasts however much it is used.
pub const MAX_LIFETIME: Duration = Duration::from_secs(12 * 60 * 60);
/// How many sessions may exist at once (each browser tab that logged in has one). The oldest is dropped beyond this.
pub const MAX_SESSIONS: usize = 32;
/// Wrong keys per client address inside [`FAILURE_WINDOW`] before the address is locked for [`LOCKOUT`].
pub const MAX_FAILURES: u32 = 5;
pub const FAILURE_WINDOW: Duration = Duration::from_secs(5 * 60);
pub const LOCKOUT: Duration = Duration::from_secs(5 * 60);
/// Audit lines kept in memory.
pub const MAX_AUDIT: usize = 400;
const MAX_TRACKED_ADDRESSES: usize = 2048;

/// One logged-in browser.
#[derive(Debug, Clone)]
pub struct Session {
    /// The token that must come back in [`CSRF_HEADER`] with every request that changes something.
    pub csrf: String,
    pub created: Instant,
    pub last_seen: Instant,
    /// The address that logged in, for the audit line.
    pub remote: IpAddr,
}

impl Session {
    fn expired(&self, now: Instant, idle: Duration, life: Duration) -> bool {
        now.duration_since(self.last_seen) > idle || now.duration_since(self.created) > life
    }
}

/// A checked session, copied out of the lock (the request handler keeps it across awaits).
#[derive(Debug, Clone)]
pub struct Active {
    pub csrf: String,
    pub remote: IpAddr,
    pub age: Duration,
}

pub struct Sessions {
    inner: Mutex<Inner>,
    /// Test hook: how long a session lives without use and in all.
    timings: Mutex<(Duration, Duration)>,
}

struct Inner {
    map: HashMap<String, Session>,
    seq: u64,
}

impl Default for Sessions {
    fn default() -> Self {
        Self { inner: Mutex::new(Inner { map: HashMap::new(), seq: 0 }), timings: Mutex::new((IDLE_TIMEOUT, MAX_LIFETIME)) }
    }
}

/// 32 random bytes as base64url, from the same generator the access key uses.
fn token() -> Option<String> {
    plinth_runtime::settings::generate_access_key().ok()
}

impl Sessions {
    /// Starts a session for `remote`. `None` only when the operating system's random generator fails, in which case the
    /// caller answers 503 and logs nobody in.
    pub fn create(&self, remote: IpAddr, now: Instant) -> Option<(String, String)> {
        let id = token()?;
        let csrf = token()?;
        let mut inner = self.inner.lock().unwrap();
        let (idle, life) = *self.timings.lock().unwrap();
        inner.map.retain(|_, s| !s.expired(now, idle, life));
        if inner.map.len() >= MAX_SESSIONS {
            // the least recently used one makes room
            if let Some(oldest) = inner.map.iter().min_by_key(|(_, s)| s.last_seen).map(|(k, _)| k.clone()) {
                inner.map.remove(&oldest);
            }
        }
        inner.seq += 1;
        inner.map.insert(id.clone(), Session { csrf: csrf.clone(), created: now, last_seen: now, remote });
        Some((id, csrf))
    }

    /// The session behind a cookie value, if it is live. Marks it used.
    pub fn check(&self, id: Option<&str>, now: Instant) -> Option<Active> {
        let id = id?;
        let (idle, life) = *self.timings.lock().unwrap();
        let mut inner = self.inner.lock().unwrap();
        let (key, session) = inner.map.iter().find(|(k, _)| constant_eq(k, id)).map(|(k, s)| (k.clone(), s.clone()))?;
        if session.expired(now, idle, life) {
            inner.map.remove(&key);
            return None;
        }
        if let Some(s) = inner.map.get_mut(&key) {
            s.last_seen = now;
        }
        Some(Active { csrf: session.csrf, remote: session.remote, age: now.duration_since(session.created) })
    }

    /// Forgets one session (logout). `true` when it existed.
    pub fn remove(&self, id: &str) -> bool {
        let mut inner = self.inner.lock().unwrap();
        let key = inner.map.keys().find(|k| constant_eq(k, id)).cloned();
        key.is_some_and(|k| inner.map.remove(&k).is_some())
    }

    /// Forgets every session (a key was changed: every browser has to log in again).
    pub fn clear(&self) -> usize {
        let mut inner = self.inner.lock().unwrap();
        let n = inner.map.len();
        inner.map.clear();
        n
    }

    pub fn len(&self) -> usize {
        self.inner.lock().unwrap().map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Drops the expired sessions now (the gateway does this on login and on a status read).
    pub fn sweep(&self, now: Instant) -> usize {
        let (idle, life) = *self.timings.lock().unwrap();
        let mut inner = self.inner.lock().unwrap();
        let before = inner.map.len();
        inner.map.retain(|_, s| !s.expired(now, idle, life));
        before - inner.map.len()
    }

    /// For tests: how long a session lives without use, and at most.
    #[doc(hidden)]
    pub fn set_timings(&self, idle: Duration, life: Duration) {
        *self.timings.lock().unwrap() = (idle, life);
    }

    /// The session timeouts in force, for the login answer.
    pub fn timings(&self) -> (Duration, Duration) {
        *self.timings.lock().unwrap()
    }
}

/// Equal without an early exit, so neither the length nor a matching prefix of a token leaks through timing.
pub fn constant_eq(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        // still walk one of them, so the length alone does not decide the time
        let _ = a.bytes().fold(0u8, |acc, c| acc | c);
        return false;
    }
    a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

// ---------------------------------------------------------------------------------------------
// cookies

/// The value of one cookie in the request's `Cookie` header.
pub fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let raw = headers.get(header::COOKIE).and_then(|v| v.to_str().ok())?;
    for part in raw.split(';') {
        let part = part.trim();
        if let Some((k, v)) = part.split_once('=') {
            if k.trim() == name {
                return Some(v.trim());
            }
        }
    }
    None
}

/// The `Set-Cookie` value for a session. `Secure` only when the browser reached the page over HTTPS (directly or through
/// a reverse proxy on this PC that says `X-Forwarded-Proto: https`): a `Secure` cookie over plain HTTP is dropped by the
/// browser and the user would be asked to log in on every page.
pub fn cookie_header(id: &str, max_age: Duration, secure: bool) -> HeaderValue {
    let mut v = format!("{COOKIE}={id}; Path=/; HttpOnly; SameSite=Strict; Max-Age={}", max_age.as_secs());
    if secure {
        v.push_str("; Secure");
    }
    HeaderValue::from_str(&v).unwrap_or_else(|_| HeaderValue::from_static("plinth_admin=; Path=/; Max-Age=0"))
}

/// The `Set-Cookie` value that removes the cookie.
pub fn clear_cookie(secure: bool) -> HeaderValue {
    let mut v = format!("{COOKIE}=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0");
    if secure {
        v.push_str("; Secure");
    }
    HeaderValue::from_str(&v).unwrap_or_else(|_| HeaderValue::from_static("plinth_admin=; Path=/; Max-Age=0"))
}

/// True when the request reached the gateway over HTTPS. The gateway itself speaks plain HTTP on a private address, so
/// this is a reverse proxy's word; it is believed only from this PC, and it can only make the cookie stricter.
pub fn is_https(headers: &HeaderMap, from_this_pc: bool) -> bool {
    from_this_pc && headers.get("x-forwarded-proto").and_then(|v| v.to_str().ok()).is_some_and(|v| v.trim().eq_ignore_ascii_case("https"))
}

// ---------------------------------------------------------------------------------------------
// login limiter

#[derive(Default)]
struct Attempts {
    failures: VecDeque<Instant>,
    locked_until: Option<Instant>,
    /// The last time this address did anything, so idle entries can be dropped.
    seen: Option<Instant>,
}

/// Wrong management keys per client address. The rules are the ones in the header; a correct key clears the address.
pub struct LoginLimiter {
    inner: Mutex<HashMap<IpAddr, Attempts>>,
    /// Test hook: (failures before a lockout, the window, the lockout).
    policy: Mutex<(u32, Duration, Duration)>,
}

impl Default for LoginLimiter {
    fn default() -> Self {
        Self { inner: Mutex::new(HashMap::new()), policy: Mutex::new((MAX_FAILURES, FAILURE_WINDOW, LOCKOUT)) }
    }
}

impl LoginLimiter {
    /// `Some(seconds to wait)` while the address is locked.
    pub fn blocked(&self, ip: IpAddr, now: Instant) -> Option<u64> {
        let mut inner = self.inner.lock().unwrap();
        let a = inner.get_mut(&ip)?;
        if let Some(until) = a.locked_until {
            if now < until {
                return Some(until.duration_since(now).as_secs().max(1));
            }
            // the lockout is over: a fresh set of attempts
            a.locked_until = None;
            a.failures.clear();
        }
        None
    }

    /// Counts one wrong key; returns whether this attempt locked the address and for how long.
    pub fn record_failure(&self, ip: IpAddr, now: Instant) -> Option<u64> {
        let (max, window, lock) = *self.policy.lock().unwrap();
        let mut inner = self.inner.lock().unwrap();
        if inner.len() >= MAX_TRACKED_ADDRESSES && !inner.contains_key(&ip) {
            inner.retain(|_, a| a.seen.is_some_and(|t| now.duration_since(t) < window) && a.locked_until.is_none_or(|u| u > now));
            if inner.len() >= MAX_TRACKED_ADDRESSES {
                return None; // a flood from thousands of addresses: memory stays bounded, new ones are not tracked
            }
        }
        let a = inner.entry(ip).or_default();
        a.seen = Some(now);
        while a.failures.front().is_some_and(|t| now.duration_since(*t) > window) {
            a.failures.pop_front();
        }
        a.failures.push_back(now);
        while a.failures.len() > max as usize {
            a.failures.pop_front();
        }
        if a.failures.len() as u32 >= max {
            a.failures.clear();
            a.locked_until = Some(now + lock);
            return Some(lock.as_secs().max(1));
        }
        None
    }

    /// A correct key: this address starts over.
    pub fn clear(&self, ip: IpAddr) {
        self.inner.lock().unwrap().remove(&ip);
    }

    /// For tests: how many failures lock an address, inside what window, for how long.
    #[doc(hidden)]
    pub fn set_policy(&self, max: u32, window: Duration, lock: Duration) {
        *self.policy.lock().unwrap() = (max, window, lock);
    }
}

// ---------------------------------------------------------------------------------------------
// audit log

/// One action, as the audit answers it. No key, no prompt and no answer text is ever part of it.
pub struct Entry<'a> {
    /// `login`, `logout`, `model_load`, `model_stop`, `lan`, `settings`, `engine`, ...
    pub action: &'a str,
    /// The model a model action was about.
    pub model: Option<&'a str>,
    /// The client address of the request.
    pub remote: Option<IpAddr>,
    /// How the caller was admitted: `session`, `management_key`, `local_proof`, `lan_no_key`, ...
    pub actor: &'a str,
    pub ok: bool,
    /// A short, secret-free sentence (an error code, a refused field name).
    pub detail: Option<&'a str>,
}

/// The last [`MAX_AUDIT`] actions, newest last.
#[derive(Default)]
pub struct Audit {
    lines: Mutex<VecDeque<Value>>,
    seq: Mutex<u64>,
}

impl Audit {
    pub fn record(&self, e: Entry<'_>) {
        let mut seq = self.seq.lock().unwrap();
        *seq += 1;
        let line = json!({
            "id": *seq,
            "ts": utc_iso(std::time::SystemTime::now()),
            "ts_ms": crate::metrics::now_ms(),
            "action": e.action,
            "model": e.model,
            "remote": e.remote.map(|r| r.to_string()),
            "actor": e.actor,
            "ok": e.ok,
            "detail": e.detail,
        });
        let mut l = self.lines.lock().unwrap();
        if l.len() >= MAX_AUDIT {
            l.pop_front();
        }
        l.push_back(line);
    }

    /// The newest `n` entries, newest first.
    pub fn recent(&self, n: usize) -> Vec<Value> {
        let l = self.lines.lock().unwrap();
        l.iter().rev().take(n).cloned().collect()
    }

    pub fn len(&self) -> usize {
        self.lines.lock().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn a_session_lives_until_it_is_not_used_or_its_lifetime_ends() {
        let s = Sessions::default();
        let t0 = Instant::now();
        let (id, csrf) = s.create(ip("192.168.1.20"), t0).unwrap();
        assert_eq!(id.len(), 43, "32 random bytes, base64url");
        assert_eq!(csrf.len(), 43);
        assert_ne!(id, csrf);
        let a = s.check(Some(&id), t0 + Duration::from_secs(30)).unwrap();
        assert_eq!((a.csrf, a.remote), (csrf.clone(), ip("192.168.1.20")));
        // keeps working while it is used: the idle time restarts on every check
        let mut t = t0;
        for _ in 0..6 {
            t += IDLE_TIMEOUT - Duration::from_secs(60);
            assert!(s.check(Some(&id), t).is_some(), "{t:?}");
        }
        // but not past the absolute lifetime
        assert!(s.check(Some(&id), t0 + MAX_LIFETIME + Duration::from_secs(1)).is_none());
        assert!(s.is_empty(), "the expired session was dropped");
    }

    #[test]
    fn an_unknown_wrong_or_absent_cookie_is_no_session() {
        let s = Sessions::default();
        let (id, _) = s.create(ip("127.0.0.1"), Instant::now()).unwrap();
        assert!(s.check(None, Instant::now()).is_none());
        assert!(s.check(Some(""), Instant::now()).is_none());
        assert!(s.check(Some(&id[..id.len() - 1]), Instant::now()).is_none(), "a prefix is not the token");
        assert!(s.check(Some(&format!("{id}x")), Instant::now()).is_none());
        assert!(s.check(Some(&id), Instant::now()).is_some());
        assert!(s.remove(&id));
        assert!(s.check(Some(&id), Instant::now()).is_none(), "logout forgets it");
        assert!(!s.remove(&id));
    }

    #[test]
    fn at_most_the_configured_number_of_sessions_exists_and_the_oldest_goes() {
        let s = Sessions::default();
        let t0 = Instant::now();
        let mut ids = Vec::new();
        for i in 0..MAX_SESSIONS {
            let (id, _) = s.create(ip("127.0.0.1"), t0 + Duration::from_secs(i as u64)).unwrap();
            ids.push(id);
        }
        assert_eq!(s.len(), MAX_SESSIONS);
        let (new, _) = s.create(ip("127.0.0.1"), t0 + Duration::from_secs(1000)).unwrap();
        assert_eq!(s.len(), MAX_SESSIONS);
        assert!(s.check(Some(&new), t0 + Duration::from_secs(1001)).is_some());
        assert!(s.check(Some(&ids[0]), t0 + Duration::from_secs(1001)).is_none(), "the least recently used one made room");
        assert!(s.check(Some(&ids[MAX_SESSIONS - 1]), t0 + Duration::from_secs(1001)).is_some());
    }

    #[test]
    fn the_cookie_is_http_only_strict_and_secure_only_over_https() {
        let plain = cookie_header("abc", Duration::from_secs(600), false).to_str().unwrap().to_string();
        assert!(plain.starts_with("plinth_admin=abc; Path=/; HttpOnly; SameSite=Strict; Max-Age=600"), "{plain}");
        assert!(!plain.contains("Secure"), "a Secure cookie over http is dropped by the browser");
        let https = cookie_header("abc", Duration::from_secs(600), true).to_str().unwrap().to_string();
        assert!(https.contains("; Secure"), "{https}");
        let cleared = clear_cookie(false).to_str().unwrap().to_string();
        assert!(cleared.contains("Max-Age=0") && cleared.contains("HttpOnly"));
        // and the cookie is read back from the header a browser sends
        let mut h = HeaderMap::new();
        h.insert(header::COOKIE, HeaderValue::from_static("other=1; plinth_admin=abc; x=y"));
        assert_eq!(cookie(&h, COOKIE), Some("abc"));
        assert_eq!(cookie(&h, "missing"), None);
        h.insert("x-forwarded-proto", HeaderValue::from_static("https"));
        assert!(is_https(&h, true));
        assert!(!is_https(&h, false), "only this PC's word counts");
    }

    #[test]
    fn login_attempts_are_limited_per_address_and_a_correct_key_clears_them() {
        let l = LoginLimiter::default();
        let t0 = Instant::now();
        for i in 0..MAX_FAILURES - 1 {
            assert_eq!(l.record_failure(ip("192.168.1.20"), t0 + Duration::from_secs(i as u64)), None);
        }
        let wait = l.record_failure(ip("192.168.1.20"), t0 + Duration::from_secs(4)).expect("the address is locked now");
        assert!((1..=LOCKOUT.as_secs()).contains(&wait), "{wait}");
        assert!(l.blocked(ip("192.168.1.20"), t0 + Duration::from_secs(5)).is_some());
        assert_eq!(l.blocked(ip("192.168.1.21"), t0 + Duration::from_secs(5)), None, "other addresses are not affected");
        // the lockout passes
        assert_eq!(l.blocked(ip("192.168.1.20"), t0 + LOCKOUT + Duration::from_secs(6)), None);
        // and one good login clears what is left
        l.record_failure(ip("192.168.1.22"), t0);
        l.clear(ip("192.168.1.22"));
        assert_eq!(l.blocked(ip("192.168.1.22"), t0), None);
        for i in 0..MAX_FAILURES - 1 {
            assert_eq!(l.record_failure(ip("192.168.1.22"), t0 + Duration::from_secs(i as u64)), None, "the count started over");
        }
    }

    #[test]
    fn a_short_test_policy_works_too() {
        let l = LoginLimiter::default();
        l.set_policy(2, Duration::from_secs(60), Duration::from_secs(30));
        let t0 = Instant::now();
        assert_eq!(l.record_failure(ip("10.0.0.2"), t0), None);
        assert_eq!(l.record_failure(ip("10.0.0.2"), t0), Some(30));
        assert_eq!(l.blocked(ip("10.0.0.2"), t0), Some(30));
        assert_eq!(l.blocked(ip("10.0.0.2"), t0 + Duration::from_secs(30)), None);
    }

    #[test]
    fn the_audit_keeps_the_newest_lines_and_never_a_key() {
        let a = Audit::default();
        for i in 0..(MAX_AUDIT + 5) {
            a.record(Entry { action: "model_load", model: Some("m"), remote: Some(ip("192.168.1.9")), actor: "session", ok: i % 2 == 0, detail: None });
        }
        assert_eq!(a.len(), MAX_AUDIT);
        let r = a.recent(3);
        assert_eq!(r.len(), 3);
        assert!(r[0]["id"].as_u64() > r[1]["id"].as_u64(), "newest first");
        let line = &r[0];
        assert_eq!(line["action"], "model_load");
        assert_eq!(line["model"], "m");
        assert_eq!(line["remote"], "192.168.1.9");
        assert_eq!(line["actor"], "session");
        assert!(line["ts"].as_str().is_some_and(|s| s.ends_with('Z')));
        assert!(line["ok"].is_boolean());
    }

    #[test]
    fn constant_comparison_ignores_length_and_prefix() {
        assert!(constant_eq("abc", "abc"));
        assert!(!constant_eq("abc", "abd"));
        assert!(!constant_eq("abc", "ab"));
        assert!(!constant_eq("", "abc"));
        assert!(constant_eq("", ""));
    }
}
