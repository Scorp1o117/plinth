//! Both sides prove they know the local management token, and the token never goes over the wire.
//!
//! Why: [`crate::local_token`] keeps requests that change something away from other programs. But a program that sends the token
//! itself hands it to whoever listens on the port. While Plinth is not running, another Windows user can bind the same loopback
//! port and wait for `plinth stop`. So the client first makes the listener prove that it knows the token, and only then sends a
//! request that carries a proof of its own. The proof binds that one request, so a program in between (or a replay) cannot use it
//! for anything else.
//!
//! ```text
//! client                                                         gateway
//!   GET /plinth/v1/auth/challenge?c=<client nonce, 32 bytes>
//!                                                         ->    server nonce (32 bytes, single use, 30 s)
//!   <- server_proof = HMAC(token, "plinth-server-v1" | client nonce | server nonce)
//!   (the client checks server_proof; if it is wrong, it stops and sends nothing else)
//!   METHOD path  + header x-plinth-local-proof: <server nonce>.<client_proof>
//!   client_proof = HMAC(token, "plinth-client-v1" | server nonce | client nonce | METHOD | path?query | SHA-256(body))
//!                                                         ->    checks it, uses the nonce up
//! ```
//!
//! All values are base64url without padding. HMAC is HMAC-SHA-256 (RFC 2104) and is compared in constant time. A challenge
//! request carries no credentials at all (not even a management key), so nothing secret reaches an unverified listener.
//!
//! Limits: the proof does not encrypt anything. A program that sits between the client and a real gateway can still read the
//! traffic and pass on the one request the user made, once. It cannot make another request and it never learns the token.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::local_token::LocalToken;
use crate::settings::base64url;

/// The request header that carries the proof of one state-changing request.
pub const PROOF_HEADER: &str = "x-plinth-local-proof";
/// The route that starts a proof.
pub const CHALLENGE_PATH: &str = "/plinth/v1/auth/challenge";
/// How long a server nonce can be used.
pub const NONCE_TTL: Duration = Duration::from_secs(30);
/// How many open challenges a gateway keeps. When it is full the oldest one goes.
pub const MAX_OPEN: usize = 256;

const SERVER_LABEL: &[u8] = b"plinth-server-v1";
const CLIENT_LABEL: &[u8] = b"plinth-client-v1";

// ------------------------------------------------------------------------------------------------ primitives

/// HMAC-SHA-256 of the concatenation of `parts`.
pub fn hmac_sha256(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    const BLOCK: usize = 64;
    let mut k = [0u8; BLOCK];
    if key.len() > BLOCK {
        k[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    inner.update(k.map(|b| b ^ 0x36));
    for p in parts {
        inner.update(p);
    }
    let inner = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(k.map(|b| b ^ 0x5c));
    outer.update(inner);
    outer.finalize().into()
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes).into()
}

/// Whether two byte strings are equal, without an early exit.
fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// base64url without padding, strictly: any other character, padding or a length that cannot occur is `None`.
pub fn base64url_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => return None,
        } as u32;
        acc = acc << 6 | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    // a trailing group of one character carries no byte; leftover bits must be zero
    (s.len() % 4 != 1 && acc == 0).then_some(out)
}

fn nonce32(s: &str) -> Option<[u8; 32]> {
    base64url_decode(s)?.try_into().ok()
}

fn random_nonce() -> Result<[u8; 32], String> {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).map_err(|e| format!("the system random number generator failed: {e}"))?;
    Ok(b)
}

/// What the gateway sends back to prove it knows the token.
pub fn server_proof(token: &LocalToken, client_nonce: &[u8; 32], server_nonce: &[u8; 32]) -> [u8; 32] {
    hmac_sha256(token.expose().as_bytes(), &[SERVER_LABEL, client_nonce, server_nonce])
}

/// What the client sends with one request. `target` is the path and the query as sent (`/plinth/v1/stop`), `method` upper case.
pub fn client_proof(token: &LocalToken, server_nonce: &[u8; 32], client_nonce: &[u8; 32], method: &str, target: &str, body: &[u8]) -> [u8; 32] {
    hmac_sha256(token.expose().as_bytes(), &[CLIENT_LABEL, server_nonce, client_nonce, method.as_bytes(), target.as_bytes(), &sha256(body)])
}

// ------------------------------------------------------------------------------------------------ gateway side

/// The challenges a gateway has handed out and not yet seen used.
#[derive(Debug)]
pub struct Challenges {
    ttl: Mutex<Duration>,
    open: Mutex<HashMap<[u8; 32], Open>>,
}

#[derive(Debug)]
struct Open {
    client_nonce: [u8; 32],
    at: Instant,
}

/// The answer to a challenge request.
#[derive(Debug, PartialEq, Eq)]
pub struct Issued {
    pub server_nonce: String,
    pub server_proof: String,
    pub expires_in_secs: u64,
}

/// Why a proof was not accepted. Every one of them is a 401.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Reject {
    /// No proof header.
    Missing,
    /// The header is not `<nonce>.<proof>` in base64url.
    Malformed,
    /// The nonce was never issued, was used already or has expired.
    UnknownNonce,
    /// The proof is not the one for this token, method, path and body.
    Mismatch,
}

impl Reject {
    pub fn reason(self) -> &'static str {
        match self {
            Reject::Missing => "no proof was sent",
            Reject::Malformed => "the proof is not in the expected form",
            Reject::UnknownNonce => "the challenge is unknown, was used already or has expired",
            Reject::Mismatch => "the proof does not belong to this request",
        }
    }
}

impl Default for Challenges {
    fn default() -> Self {
        Challenges { ttl: Mutex::new(NONCE_TTL), open: Mutex::new(HashMap::new()) }
    }
}

impl Challenges {
    /// Changes how long a challenge lives (tests use a short time).
    pub fn set_ttl(&self, ttl: Duration) {
        *self.ttl.lock().unwrap() = ttl;
    }

    fn ttl(&self) -> Duration {
        *self.ttl.lock().unwrap()
    }

    /// Answers a challenge request. `None` when `client_nonce` is not 32 bytes of base64url, or no random number came.
    pub fn issue(&self, token: &LocalToken, client_nonce: &str, now: Instant) -> Option<Issued> {
        let cn = nonce32(client_nonce)?;
        let sn = random_nonce().ok()?;
        let ttl = self.ttl();
        let mut open = self.open.lock().unwrap();
        open.retain(|_, o| now.saturating_duration_since(o.at) < ttl);
        if open.len() >= MAX_OPEN {
            if let Some(oldest) = open.iter().min_by_key(|(_, o)| o.at).map(|(k, _)| *k) {
                open.remove(&oldest);
            }
        }
        open.insert(sn, Open { client_nonce: cn, at: now });
        Some(Issued { server_nonce: base64url(&sn), server_proof: base64url(&server_proof(token, &cn, &sn)), expires_in_secs: ttl.as_secs() })
    }

    /// Checks the proof header of one request and uses its challenge up, whatever the outcome (a wrong guess burns the nonce).
    pub fn check(&self, token: &LocalToken, header: Option<&str>, method: &str, target: &str, body: &[u8], now: Instant) -> Result<(), Reject> {
        let header = header.ok_or(Reject::Missing)?.trim();
        let (n, p) = header.split_once('.').ok_or(Reject::Malformed)?;
        let sn = nonce32(n).ok_or(Reject::Malformed)?;
        let presented = base64url_decode(p).filter(|v| v.len() == 32).ok_or(Reject::Malformed)?;
        let open = self.open.lock().unwrap().remove(&sn).ok_or(Reject::UnknownNonce)?;
        if now.saturating_duration_since(open.at) >= self.ttl() {
            return Err(Reject::UnknownNonce);
        }
        let want = client_proof(token, &sn, &open.client_nonce, method, target, body);
        if ct_eq(&want, &presented) {
            Ok(())
        } else {
            Err(Reject::Mismatch)
        }
    }

    /// How many challenges are waiting (for tests).
    pub fn open_count(&self) -> usize {
        self.open.lock().unwrap().len()
    }
}

// ------------------------------------------------------------------------------------------------ client side

/// Why a request to the local gateway was not sent or not answered.
#[derive(Debug)]
pub enum PeerError {
    /// The program that answers is not a Plinth that knows the token. Nothing but the challenge was sent to it.
    Unverified(String),
    /// The gateway answered the challenge with a refusal of its own (a key is needed, too many attempts, ...).
    Refused { status: u16, body: Value },
    /// The connection or the answer failed.
    Transport(reqwest::Error),
    /// This side could not make a nonce.
    Local(String),
}

impl std::fmt::Display for PeerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PeerError::Unverified(why) => write!(f, "the program that answers at this address did not prove that it is Plinth ({why})"),
            PeerError::Refused { status, .. } => write!(f, "the gateway refused the challenge (HTTP {status})"),
            PeerError::Transport(e) => write!(f, "{e}"),
            PeerError::Local(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for PeerError {}

impl From<reqwest::Error> for PeerError {
    fn from(e: reqwest::Error) -> Self {
        PeerError::Transport(e)
    }
}

/// A client for the management API of a gateway on this PC: no redirect is followed (a redirect would carry headers to
/// another origin and the answer of a program that was not asked) and no proxy is used.
pub fn client_builder() -> reqwest::ClientBuilder {
    crate::download::remote::init_tls();
    reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).no_proxy()
}

/// Runs the challenge against the program at `origin` (`http://127.0.0.1:17870`) and checks its proof. Returns the two nonces.
/// Nothing secret is sent: the challenge request has no credentials.
async fn challenge(client: &reqwest::Client, origin: &str, token: &LocalToken) -> Result<([u8; 32], [u8; 32]), PeerError> {
    let cn = random_nonce().map_err(PeerError::Local)?;
    let resp = client.get(format!("{origin}{CHALLENGE_PATH}?c={}", base64url(&cn))).timeout(Duration::from_secs(10)).send().await?;
    let status = resp.status();
    if !status.is_success() {
        let body: Value = resp.json().await.unwrap_or(Value::Null);
        // an answer that is not a refusal Plinth gives (a missing route, a web server's page, ...) is not a verified peer either
        return Err(match status.as_u16() {
            401 | 403 | 429 | 503 => PeerError::Refused { status: status.as_u16(), body },
            s => PeerError::Unverified(format!("it answered the challenge with HTTP {s}")),
        });
    }
    let v: Value = resp.json().await.map_err(|_| PeerError::Unverified("its answer to the challenge is not the expected JSON".into()))?;
    let sn = v.get("server_nonce").and_then(Value::as_str).and_then(nonce32).ok_or_else(|| PeerError::Unverified("its answer to the challenge has no server nonce".into()))?;
    let proof = v.get("server_proof").and_then(Value::as_str).and_then(base64url_decode).ok_or_else(|| PeerError::Unverified("its answer to the challenge has no proof".into()))?;
    if !ct_eq(&server_proof(token, &cn, &sn), &proof) {
        return Err(PeerError::Unverified("its proof is wrong: it does not know the local management token".into()));
    }
    Ok((cn, sn))
}

/// Makes the program at `origin` prove that it knows `token`, and nothing more. For a request that carries a secret of its own
/// (the management key) but needs no proof from the caller, such as a read: run this first, and send the request only when it
/// returns `Ok`.
pub async fn verify(client: &reqwest::Client, origin: &str, token: &LocalToken) -> Result<(), PeerError> {
    challenge(client, origin, token).await.map(|_| ())
}

/// The URL as the HTTP client will put it on the wire, and its path and query as the gateway will read them. The proof signs
/// these, not the text the caller wrote: the URL parser percent-encodes a space or a non-ASCII character in the query, and
/// resolves `..` in the path.
pub fn wire_target(origin: &str, target: &str) -> Result<(reqwest::Url, String), PeerError> {
    let url = reqwest::Url::parse(&format!("{origin}{target}")).map_err(|_| PeerError::Local("the address of the request is not valid".into()))?;
    let wire = match url.query() {
        Some(q) => format!("{}?{q}", url.path()),
        None => url.path().to_string(),
    };
    Ok((url, wire))
}

/// Makes the program at `origin` (`http://127.0.0.1:17870`) prove that it knows `token`, and returns the proof header for the
/// request `method` `target` (path and query, as [`wire_target`] gives them) with `body`. Nothing secret is sent.
pub async fn prove(client: &reqwest::Client, origin: &str, token: &LocalToken, method: &str, target: &str, body: &[u8]) -> Result<String, PeerError> {
    let (cn, sn) = challenge(client, origin, token).await?;
    Ok(format!("{}.{}", base64url(&sn), base64url(&client_proof(token, &sn, &cn, method, target, body))))
}

/// Sends a request that changes something to the gateway at `origin`: first the challenge, then the request with its proof.
/// `body` is sent as JSON (the bytes the proof covers are the bytes sent), and the proof covers the path and query as they go
/// on the wire ([`wire_target`]). `decorate` adds what else the request carries (a management key); it is called only after
/// the gateway has proved itself, so no secret goes to an unverified program.
pub async fn send_signed(
    client: &reqwest::Client,
    origin: &str,
    token: &LocalToken,
    method: reqwest::Method,
    target: &str,
    body: Option<&Value>,
    decorate: impl FnOnce(reqwest::RequestBuilder) -> reqwest::RequestBuilder,
) -> Result<reqwest::Response, PeerError> {
    let bytes = match body {
        Some(v) => serde_json::to_vec(v).map_err(|e| PeerError::Local(e.to_string()))?,
        None => Vec::new(),
    };
    let (url, wire) = wire_target(origin, target)?;
    let proof = prove(client, origin, token, method.as_str(), &wire, &bytes).await?;
    let mut rb = client.request(method, url).header(PROOF_HEADER, proof);
    if body.is_some() {
        rb = rb.header(reqwest::header::CONTENT_TYPE, "application/json").body(bytes);
    }
    Ok(decorate(rb).send().await?)
}

/// Sends a read to the gateway at `origin`. Without `key` it is a plain request. With one, the gateway has to prove that it
/// knows `token` first (see [`verify`]) and only then gets the request with the key, so the key never goes to an unverified
/// program. `target` is the path and query.
pub async fn send_read(client: &reqwest::Client, origin: &str, token: Option<&LocalToken>, target: &str, key: Option<&str>, timeout: Option<Duration>) -> Result<reqwest::Response, PeerError> {
    let (url, _) = wire_target(origin, target)?;
    let mut rb = client.get(url);
    if let Some(t) = timeout {
        rb = rb.timeout(t);
    }
    let Some(key) = key else {
        return Ok(rb.send().await?);
    };
    let Some(token) = token else {
        return Err(PeerError::Local("there is no local management token for this Windows user yet, so the gateway cannot be told from another program: start Plinth (the app, or `plinth serve`) once as this user".into()));
    };
    verify(client, origin, token).await?;
    Ok(rb.bearer_auth(key).send().await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token() -> LocalToken {
        LocalToken::parse("test-local-token-0123456789-abcdefghijklmnopqrstuv").unwrap()
    }

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    #[test]
    fn hmac_matches_the_rfc_4231_vectors() {
        // test case 1
        assert_eq!(hex(&hmac_sha256(&[0x0b; 20], &[b"Hi There"])), "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7");
        // test case 2, the data in two parts
        assert_eq!(hex(&hmac_sha256(b"Jefe", &[b"what do ya want ", b"for nothing?"])), "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
        // test case 6: a key longer than the block
        assert_eq!(
            hex(&hmac_sha256(&[0xaa; 131], &[b"Test Using Larger Than Block-Size Key - Hash Key First"])),
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
    }

    #[test]
    fn base64url_round_trips_and_refuses_anything_else() {
        for n in [0usize, 1, 2, 3, 31, 32, 33] {
            let v: Vec<u8> = (0..n as u8).map(|i| i.wrapping_mul(37)).collect();
            assert_eq!(base64url_decode(&base64url(&v)), Some(v));
        }
        for bad in ["A", "AA=", "a+b/", "a b", "AB", "AAAAA"] {
            assert_eq!(base64url_decode(bad), None, "{bad}");
        }
    }

    fn issue(ch: &Challenges, now: Instant) -> ([u8; 32], Issued, [u8; 32]) {
        let cn = random_nonce().unwrap();
        let i = ch.issue(&token(), &base64url(&cn), now).unwrap();
        let sn = nonce32(&i.server_nonce).unwrap();
        (cn, i, sn)
    }

    fn header(sn: &[u8; 32], cn: &[u8; 32], method: &str, target: &str, body: &[u8]) -> String {
        format!("{}.{}", base64url(sn), base64url(&client_proof(&token(), sn, cn, method, target, body)))
    }

    #[test]
    fn a_proof_for_exactly_this_request_passes_once() {
        let ch = Challenges::default();
        let now = Instant::now();
        let (cn, i, sn) = issue(&ch, now);
        assert_eq!(base64url_decode(&i.server_proof).unwrap(), server_proof(&token(), &cn, &sn));
        let h = header(&sn, &cn, "POST", "/plinth/v1/stop", b"{}");
        assert_eq!(ch.check(&token(), Some(&h), "POST", "/plinth/v1/stop", b"{}", now), Ok(()));
        assert_eq!(ch.check(&token(), Some(&h), "POST", "/plinth/v1/stop", b"{}", now), Err(Reject::UnknownNonce), "a replay");
        assert_eq!(ch.open_count(), 0);
    }

    #[test]
    fn a_proof_is_bound_to_method_path_query_and_body() {
        let now = Instant::now();
        for (m, t, b) in [("GET", "/plinth/v1/stop", &b"{}"[..]), ("POST", "/plinth/v1/shutdown", b"{}"), ("POST", "/plinth/v1/stop?x=1", b"{}"), ("POST", "/plinth/v1/stop", b"{ }")] {
            let ch = Challenges::default();
            let (cn, _, sn) = issue(&ch, now);
            let h = header(&sn, &cn, "POST", "/plinth/v1/stop", b"{}");
            assert_eq!(ch.check(&token(), Some(&h), m, t, b, now), Err(Reject::Mismatch), "{m} {t}");
            assert_eq!(ch.open_count(), 0, "a wrong guess uses the nonce up");
        }
    }

    #[test]
    fn a_proof_made_with_another_token_or_another_challenge_fails() {
        let ch = Challenges::default();
        let now = Instant::now();
        let (cn, _, sn) = issue(&ch, now);
        let other = LocalToken::parse("another-local-token-0123456789-abcdefghijklmnopq").unwrap();
        let h = format!("{}.{}", base64url(&sn), base64url(&client_proof(&other, &sn, &cn, "POST", "/x", b"")));
        assert_eq!(ch.check(&token(), Some(&h), "POST", "/x", b"", now), Err(Reject::Mismatch));
        // a client nonce that is not the one the challenge was issued for
        let (_, _, sn2) = issue(&ch, now);
        let h = header(&sn2, &[7u8; 32], "POST", "/x", b"");
        assert_eq!(ch.check(&token(), Some(&h), "POST", "/x", b"", now), Err(Reject::Mismatch));
    }

    #[test]
    fn an_expired_challenge_is_refused() {
        let ch = Challenges::default();
        let t0 = Instant::now();
        let (cn, _, sn) = issue(&ch, t0);
        let h = header(&sn, &cn, "POST", "/x", b"");
        assert_eq!(ch.check(&token(), Some(&h), "POST", "/x", b"", t0 + NONCE_TTL), Err(Reject::UnknownNonce));
        let (cn, _, sn) = issue(&ch, t0);
        let h = header(&sn, &cn, "POST", "/x", b"");
        assert_eq!(ch.check(&token(), Some(&h), "POST", "/x", b"", t0 + NONCE_TTL - Duration::from_millis(1)), Ok(()));
    }

    #[test]
    fn missing_and_malformed_headers_are_told_apart_and_nothing_is_used_up() {
        let ch = Challenges::default();
        let now = Instant::now();
        let (_, _, _sn) = issue(&ch, now);
        assert_eq!(ch.check(&token(), None, "POST", "/x", b"", now), Err(Reject::Missing));
        for bad in ["", "abc", "a.b", "!!.??", &format!("{}.{}", "A".repeat(43), "A".repeat(10))] {
            assert_eq!(ch.check(&token(), Some(bad), "POST", "/x", b"", now), Err(Reject::Malformed), "{bad}");
        }
        assert_eq!(ch.open_count(), 1);
    }

    #[test]
    fn a_challenge_request_needs_a_32_byte_nonce_and_the_store_is_bounded() {
        let ch = Challenges::default();
        let now = Instant::now();
        assert!(ch.issue(&token(), "", now).is_none());
        assert!(ch.issue(&token(), &base64url(&[1u8; 16]), now).is_none());
        assert!(ch.issue(&token(), "not base64 !", now).is_none());
        for i in 0..MAX_OPEN + 50 {
            ch.issue(&token(), &base64url(&[i as u8; 32]), now + Duration::from_millis(i as u64)).unwrap();
        }
        assert_eq!(ch.open_count(), MAX_OPEN);
        // expired ones are dropped first
        ch.issue(&token(), &base64url(&[9u8; 32]), now + NONCE_TTL * 2).unwrap();
        assert_eq!(ch.open_count(), 1);
    }

    #[test]
    fn the_signed_target_is_the_one_on_the_wire() {
        let (url, wire) = wire_target("http://127.0.0.1:1", "/plinth/v1/autoload?note=a b&x=\u{e9}").unwrap();
        assert_eq!(wire, "/plinth/v1/autoload?note=a%20b&x=%C3%A9");
        assert_eq!(format!("{}?{}", url.path(), url.query().unwrap()), wire);
        // dot segments are resolved by the parser, so the signed path is the resolved one
        assert_eq!(wire_target("http://127.0.0.1:1", "/plinth/v1/x/../stop").unwrap().1, "/plinth/v1/stop");
        // nothing to encode: unchanged; no query: no question mark
        assert_eq!(wire_target("http://127.0.0.1:1", "/plinth/v1/models?id=a%2Fb").unwrap().1, "/plinth/v1/models?id=a%2Fb");
        assert_eq!(wire_target("http://127.0.0.1:1", "/plinth/v1/stop").unwrap().1, "/plinth/v1/stop");
    }
}
