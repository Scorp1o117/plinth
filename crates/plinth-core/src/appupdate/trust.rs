//! The signed update channel: a detached minisign signature over the exact bytes of `latest.json`.
//!
//! `latest.json` keeps the 0.1.5+ shape. The signature is published next to it as `latest.json.minisig`, so an old
//! client (0.1.5–0.1.7) reads the manifest exactly as before and ignores the extra file. A client that has the manifest
//! public key embedded verifies the signature *before* it uses any URL, sha256 or size from the manifest:
//!
//! * a mirror may serve the bytes, but it cannot change them — a different `latest.json` needs a new signature, and the
//!   signature needs the release key;
//! * the package signature (Windows, checked by `tauri-plugin-updater`) and the sha256/size (Linux, checked by
//!   [`super::verify_file`]) still guard the package itself; this module only makes the manifest trustworthy.
//!
//! Everything here is pure: no network, no clock, no disk. The desktop crate owns the HTTP loop, the state file and the
//! UI. That is what the unit tests below exercise, on any platform.
//!
//! ## Trust modes and the migration window
//!
//! A build with no embedded manifest key is in [`TrustMode::UnsignedAllowed`]: it accepts the 0.1.5–0.1.7 manifest it
//! always read, so the first signed release can still update an old client that knows nothing about signatures. Once a
//! key is embedded ([`TrustMode::Required`]) an unsigned manifest is refused, but a source that has no signature file at
//! all is skipped to the next source (an old mirror, not an attack); a signature that is present and does not verify is
//! fatal and stops the source walk. The new client never installs a package whose own signature (Windows) or sha256 and
//! size (Linux) fail.
//!
//! ## Replay and rollback
//!
//! A valid signature only proves "the release key signed these bytes". It does not prove "these bytes are the newest
//! release". So the gate also refuses a version below the installed one, a `pub_date` older than the newest accepted one
//! (a replayed manifest), a `pub_date` older than [`DEFAULT_MAX_AGE_DAYS`], and a `pub_date` in the future beyond a
//! clock-skew allowance. The last accepted `{version, pub_date}` is kept in `<data>/updates/manifest-state.json`.
//!
//! ## Mirrors
//!
//! A package URL inside the manifest is always this repository's GitHub release asset. When a mirror is configured its
//! base is applied with [`mirror_package_url`], which accepts only the explicit `<mirror-base>/<official asset url>`
//! shape (the shape gh-proxy and its siblings use), validates both halves, and recomputes the expected path in
//! [`is_approved_package_url`] instead of trusting a text prefix. Pages serves metadata only; it is never a package host.

use super::{
    asset_file_name, is_https_url, is_release_asset_url, parse_manifest, parse_version, LinuxEntry, Manifest, PackageKind, Plan, Refuse,
};
use crate::msg::Code;
use minisign_verify::{PublicKey, Signature};
use serde_json::Value;
use std::fmt;

/// The manifest file name inside a signature's trusted comment. The signature covers the bytes, the comment names what
/// was signed, and [`gate_bytes`] requires both to agree.
pub const MANIFEST_FILE: &str = "latest.json";
/// The detached signature is published as `<manifest>.minisig`.
pub const SIGNATURE_SUFFIX: &str = ".minisig";
/// The signed metadata copy on GitHub Pages. No binary or model traffic is served from there.
pub const PAGES_MANIFEST_URL: &str = "https://plinth.sc117.org/updates/latest.json";
/// How old `pub_date` may be before the manifest is treated as stale. Generous: a release older than this means the
/// channel itself has not been refreshed, and silently accepting it would make a replay of an old release look current.
pub const DEFAULT_MAX_AGE_DAYS: i64 = 400;
/// A `pub_date` this far in the future is a clock or a forged manifest, not a normal release.
pub const FUTURE_SKEW_SECS: i64 = 48 * 3600;
/// A manifest larger than this is not a manifest (the desktop fetch enforces the same cap on the body).
pub const MAX_MANIFEST_BYTES: usize = 1024 * 1024;

// ---- keys and signatures ------------------------------------------------------------------------------------------

/// Why an embedded manifest public key cannot be used.
#[derive(Debug, PartialEq, Eq)]
pub enum KeyError {
    Empty,
    Encoding,
    Algorithm,
}

impl fmt::Display for KeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "the manifest public key is empty"),
            Self::Encoding => write!(f, "the manifest public key is not a base64 minisign key"),
            Self::Algorithm => write!(f, "the manifest public key is not an Ed25519 minisign key"),
        }
    }
}

/// One embedded manifest public key. The encoded form is the base64 of `Ed` + 8-byte key id + 32-byte key, exactly the
/// second line of a `minisign.pub` file, which is what `release-config.env` carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestKey {
    encoded: String,
    key_id: [u8; 8],
}

impl ManifestKey {
    /// Read a key from either the one-line base64 value or a whole two-line `minisign.pub` file.
    pub fn parse(text: &str) -> Result<Self, KeyError> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(KeyError::Empty);
        }
        // A public key file starts with an untrusted comment line; the key is the next non-empty line.
        let line = trimmed.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with("untrusted comment:")).unwrap_or("");
        if line.is_empty() {
            return Err(KeyError::Encoding);
        }
        // Decode here first: the crate reports a bad algorithm and bad encoding with the same error, and the two are
        // different problems for a maintainer reading the build failure.
        let decoded = base64_decode(line).ok_or(KeyError::Encoding)?;
        if decoded.len() != 42 {
            return Err(KeyError::Encoding);
        }
        if &decoded[0..2] != b"Ed" && &decoded[0..2] != b"ED" {
            return Err(KeyError::Algorithm);
        }
        PublicKey::from_base64(line).map_err(|_| KeyError::Encoding)?;
        let mut key_id = [0u8; 8];
        key_id.copy_from_slice(&decoded[2..10]);
        Ok(Self { encoded: line.to_string(), key_id })
    }

    /// The canonical base64 value, as it goes into `release-config.env` and into the public key file.
    pub fn encoded(&self) -> &str {
        &self.encoded
    }

    /// The key id as uppercase hex, the word `minisign` prints and the trusted-comment tools show.
    pub fn key_id_hex(&self) -> String {
        self.key_id.iter().map(|b| format!("{b:02X}")).collect()
    }
}

/// A very small base64 decoder for the standard alphabet with padding (the minisign files use exactly that).
fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let bytes = s.trim().as_bytes();
    if bytes.is_empty() || bytes.len() % 4 != 0 {
        return None;
    }
    let value = |c: u8| -> Option<u8> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        })
    };
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for chunk in bytes.chunks(4) {
        let pad = chunk.iter().filter(|c| **c == b'=').count();
        if pad > 2 {
            return None;
        }
        let a = value(chunk[0])?;
        let b = value(chunk[1])?;
        let c = if chunk[2] == b'=' { 0 } else { value(chunk[2])? };
        let d = if chunk[3] == b'=' { 0 } else { value(chunk[3])? };
        let n = (u32::from(a) << 18) | (u32::from(b) << 12) | (u32::from(c) << 6) | u32::from(d);
        out.push((n >> 16) as u8);
        if pad < 2 {
            out.push((n >> 8) as u8);
        }
        if pad < 1 {
            out.push(n as u8);
        }
    }
    Some(out)
}

/// How a manifest was authenticated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrustMode {
    /// A key is embedded: every manifest needs a valid detached signature.
    Required,
    /// No key is embedded yet (the 0.1.5–0.1.7 channel): an unsigned manifest is accepted, and the caller says so in the
    /// update card. A package that fails its own signature/hash is still refused.
    UnsignedAllowed,
}

/// The keys and the bounds a client trusts.
#[derive(Debug, Clone)]
pub struct Trust {
    pub mode: TrustMode,
    pub keys: Vec<ManifestKey>,
    pub max_age_secs: i64,
    pub future_skew_secs: i64,
}

impl Trust {
    /// A signed channel with the keys this build embeds.
    pub fn required(keys: Vec<ManifestKey>) -> Self {
        Self { mode: if keys.is_empty() { TrustMode::UnsignedAllowed } else { TrustMode::Required }, keys, max_age_secs: DEFAULT_MAX_AGE_DAYS * 86_400, future_skew_secs: FUTURE_SKEW_SECS }
    }

    /// The migration mode: no manifest key in this build, so the old unsigned manifest is still readable.
    pub fn unsigned() -> Self {
        Self { mode: TrustMode::UnsignedAllowed, keys: Vec::new(), max_age_secs: DEFAULT_MAX_AGE_DAYS * 86_400, future_skew_secs: FUTURE_SKEW_SECS }
    }

    pub fn enforced(&self) -> bool {
        self.mode == TrustMode::Required
    }
}

/// Why a manifest signature is refused.
#[derive(Debug, PartialEq, Eq)]
pub enum SignatureError {
    /// The channel requires a signature and this source did not serve one.
    Missing,
    /// The signature file is not a minisign signature.
    Malformed(String),
    /// A signature was made by a key this build does not embed.
    UnknownKey(String),
    /// The bytes are not the bytes that were signed.
    Invalid,
    /// The signature is valid, but its trusted comment names another file or another version.
    Comment { detail: String },
}

impl fmt::Display for SignatureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing => write!(f, "the signed update channel requires a {MANIFEST_FILE}{SIGNATURE_SUFFIX} signature and none was served"),
            Self::Malformed(e) => write!(f, "the manifest signature is not a minisign signature: {e}"),
            Self::UnknownKey(id) => write!(f, "the manifest signature was made by key {id}, which this build does not embed"),
            Self::Invalid => write!(f, "the manifest signature does not match the manifest bytes"),
            Self::Comment { detail } => write!(f, "the manifest signature's trusted comment is not usable: {detail}"),
        }
    }
}

/// Verify `body` against a detached minisign signature with any embedded key. The trusted comment is checked later,
/// once the manifest version is known (it must name this version); this function only proves the bytes.
///
/// Both minisign forms are accepted: the pre-hashed `ED` form minisign writes by default, and the legacy `Ed` form
/// (signature over the raw bytes). The form is inside the signature the release key produced, not something a mirror can
/// choose.
pub fn verify_detached(body: &[u8], signature_text: &str, keys: &[ManifestKey]) -> Result<String, SignatureError> {
    let sig = Signature::decode(signature_text.trim()).map_err(|e| SignatureError::Malformed(e.to_string()))?;
    if body.len() > MAX_MANIFEST_BYTES {
        return Err(SignatureError::Malformed("the manifest is larger than 1 MiB".into()));
    }
    let mut last = SignatureError::UnknownKey("(none)".into());
    for key in keys {
        let Ok(public) = PublicKey::from_base64(key.encoded()) else { continue };
        match public.verify(body, &sig, true) {
            Ok(()) => return Ok(sig.trusted_comment().to_string()),
            Err(minisign_verify::Error::UnexpectedKeyId) => last = SignatureError::UnknownKey(key.key_id_hex()),
            Err(minisign_verify::Error::UnexpectedAlgorithm) => last = SignatureError::Malformed("unsupported signature algorithm".into()),
            Err(_) => last = SignatureError::Invalid,
        }
    }
    Err(last)
}

/// The trusted comment must name `latest.json` and the version the manifest carries, so a signature for one release
/// cannot be paired with the bytes of another (the bytes are already covered; this is the readable, testable half).
fn check_trusted_comment(comment: &str, version: &str) -> Result<(), SignatureError> {
    let mut file = None;
    let mut named_version = None;
    for token in comment.split_whitespace() {
        if let Some(v) = token.strip_prefix("file:") {
            file = Some(v);
        } else if let Some(v) = token.strip_prefix("version:") {
            named_version = Some(v);
        }
    }
    if file != Some(MANIFEST_FILE) {
        return Err(SignatureError::Comment { detail: format!("it names the file {:?}, not {MANIFEST_FILE}", file.unwrap_or("(none)")) });
    }
    if named_version != Some(version) {
        return Err(SignatureError::Comment { detail: format!("it names the version {:?}, not {version}", named_version.unwrap_or("(none)")) });
    }
    Ok(())
}

// ---- the manifest gate --------------------------------------------------------------------------------------------

/// The last accepted `{version, pub_date}`, kept across starts so a replayed manifest is recognised.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcceptedState {
    pub version: String,
    pub pub_date: String,
    pub pub_date_unix: i64,
}

impl AcceptedState {
    pub fn to_json(&self) -> Value {
        serde_json::json!({ "version": self.version, "pub_date": self.pub_date, "pub_date_unix": self.pub_date_unix })
    }

    /// Read a state file. A record without a comparable version is ignored rather than trusted (it cannot make a
    /// manifest stale if it cannot be read).
    pub fn from_json(v: &Value) -> Option<Self> {
        let version = v.get("version").and_then(Value::as_str)?.trim().to_string();
        let pub_date = v.get("pub_date").and_then(Value::as_str)?.trim().to_string();
        let pub_date_unix = v
            .get("pub_date_unix")
            .and_then(Value::as_i64)
            .or_else(|| parse_pub_date(&pub_date))?;
        parse_version(&version).ok()?;
        Some(Self { version, pub_date, pub_date_unix })
    }
}

/// Whether the accepted manifest is an upgrade or is already the running version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Newer,
    UpToDate,
}

/// A manifest that passed the signature, version and freshness gate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Accepted {
    pub manifest: Manifest,
    pub signed: bool,
    pub pub_date_unix: i64,
    pub verdict: Verdict,
    pub state: AcceptedState,
}

/// Why a manifest is not usable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateError {
    /// A required signature is missing. Retryable: an old mirror that predates the signed channel is skipped.
    MissingSignature,
    /// A signature is present but does not verify. Fatal: a mirror that serves one is not asked again.
    InvalidSignature(String),
    /// The manifest itself is unusable (JSON, version, a URL, `pub_date`).
    Manifest(String),
    /// The manifest names a version below the installed one.
    Downgrade { offered: String, installed: String },
    /// The manifest's `pub_date` is older than the accepted maximum age.
    Stale { pub_date: String, age_days: i64, max_days: i64 },
    /// The manifest's `pub_date` is in the future beyond the clock-skew allowance.
    FutureDated { pub_date: String },
    /// The manifest is older than one this client already accepted.
    Replay { version: String, pub_date: String, last_pub_date: String },
}

impl GateError {
    /// A missing or bad signature is an attack signal, not a reason to ask another mirror. Everything else is
    /// source-specific (a stale or broken mirror) and the caller tries the next source.
    pub fn retry_next(&self) -> bool {
        !matches!(self, Self::InvalidSignature(_))
    }

    /// The stable code the update card words.
    pub fn code(&self) -> Code {
        match self {
            Self::MissingSignature => Code::AppUpdateSignatureMissing,
            Self::InvalidSignature(_) => Code::AppUpdateSignature,
            Self::Downgrade { .. } => Code::AppUpdateDowngrade,
            Self::Stale { .. } | Self::FutureDated { .. } | Self::Replay { .. } => Code::AppUpdateStale,
            Self::Manifest(_) => Code::AppUpdateOther,
        }
    }

    pub fn detail(&self) -> String {
        self.to_string()
    }
}

impl fmt::Display for GateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingSignature => write!(f, "no {MANIFEST_FILE}{SIGNATURE_SUFFIX} is served and this build requires a signed update channel"),
            Self::InvalidSignature(e) => write!(f, "the manifest signature was refused: {e}"),
            Self::Manifest(e) => write!(f, "the manifest is unusable: {e}"),
            Self::Downgrade { offered, installed } => {
                write!(f, "the manifest offers {offered}, which is older than the installed {installed}; a downgrade is never installed")
            }
            Self::Stale { pub_date, age_days, max_days } => {
                write!(f, "the manifest was published {pub_date} ({age_days} days ago, the limit is {max_days}); it is stale and was not used")
            }
            Self::FutureDated { pub_date } => write!(f, "the manifest was published {pub_date}, which is in the future; it was not used"),
            Self::Replay { version, pub_date, last_pub_date } => {
                write!(f, "manifest {version} was published {pub_date}, older than the already accepted {last_pub_date}; it is a replay and was not used")
            }
        }
    }
}

/// Verify a manifest, then gate it on the installed version, the clock and the last accepted manifest.
///
/// The signature is checked over the exact `body` bytes before anything inside the body is used. `last` is the state the
/// caller kept from the previous accepted manifest (`None` on the first run). `now_unix` is passed in, so the tests are
/// deterministic and the desktop and the CLI share one clock source.
pub fn gate_bytes(
    body: &[u8],
    signature: Option<&str>,
    trust: &Trust,
    installed: &str,
    last: Option<&AcceptedState>,
    now_unix: i64,
) -> Result<Accepted, GateError> {
    if body.len() > MAX_MANIFEST_BYTES {
        return Err(GateError::Manifest("the manifest is larger than 1 MiB".into()));
    }
    let (comment, signed) = match (trust.enforced(), signature) {
        (true, None) => return Err(GateError::MissingSignature),
        (true, Some(sig)) => {
            let comment = verify_detached(body, sig, &trust.keys).map_err(|e| GateError::InvalidSignature(e.to_string()))?;
            (Some(comment), true)
        }
        (false, Some(sig)) => {
            // No key to check it with; the manifest is still covered by the package signature/hash. Do not pretend it
            // was verified.
            let _ = sig;
            (None, false)
        }
        (false, None) => (None, false),
    };
    let text = std::str::from_utf8(body).map_err(|e| GateError::Manifest(format!("the manifest is not UTF-8: {e}")))?;
    let manifest = parse_manifest(text).map_err(|e| GateError::Manifest(e.to_string()))?;
    if let Some(comment) = comment {
        check_trusted_comment(&comment, &manifest.version).map_err(|e| GateError::InvalidSignature(e.to_string()))?;
    }
    let verdict = match parse_version(&manifest.version) {
        Ok(offered) => match parse_version(installed) {
            Ok(current) if offered > current => Verdict::Newer,
            Ok(current) if offered == current => Verdict::UpToDate,
            Ok(current) => {
                return Err(GateError::Downgrade { offered: manifest.version.clone(), installed: current.to_string() });
            }
            Err(e) => return Err(GateError::Manifest(format!("the running version cannot be compared: {e}"))),
        },
        Err(e) => return Err(GateError::Manifest(e.to_string())),
    };
    let pub_date = manifest.pub_date.clone().ok_or_else(|| GateError::Manifest("it has no pub_date".into()))?;
    let published = parse_pub_date(&pub_date).ok_or_else(|| GateError::Manifest(format!("its pub_date {pub_date:?} is not an RFC 3339 UTC time")))?;
    if published > now_unix + trust.future_skew_secs {
        return Err(GateError::FutureDated { pub_date });
    }
    let age = now_unix - published;
    if age > trust.max_age_secs {
        return Err(GateError::Stale { pub_date: pub_date.clone(), age_days: age.div_euclid(86_400), max_days: trust.max_age_secs.div_euclid(86_400) });
    }
    if let Some(last) = last {
        if published < last.pub_date_unix {
            return Err(GateError::Replay { version: manifest.version.clone(), pub_date: pub_date.clone(), last_pub_date: last.pub_date.clone() });
        }
        // The same version and the same date is the same manifest: fine. A lower version is already a downgrade above.
        let _ = &last.version;
    }
    Ok(Accepted {
        state: AcceptedState { version: manifest.version.clone(), pub_date, pub_date_unix: published },
        manifest,
        signed,
        pub_date_unix: published,
        verdict,
    })
}

/// [`gate_bytes`] for a caller that already holds a string.
pub fn gate(
    body: &str,
    signature: Option<&str>,
    trust: &Trust,
    installed: &str,
    last: Option<&AcceptedState>,
    now_unix: i64,
) -> Result<Accepted, GateError> {
    gate_bytes(body.as_bytes(), signature, trust, installed, last, now_unix)
}

/// The reason a whole source walk ended, chosen so the card names the most useful cause: a bad signature beats a stale
/// mirror, which beats "the network was down".
pub fn final_error(errors: Vec<(String, GateError)>) -> GateError {
    if let Some((_, e)) = errors.iter().find(|(_, e)| !e.retry_next()) {
        return e.clone();
    }
    if let Some((_, e)) = errors.iter().find(|(_, e)| matches!(e, GateError::Downgrade { .. } | GateError::Replay { .. } | GateError::Stale { .. } | GateError::FutureDated { .. })) {
        return e.clone();
    }
    errors.into_iter().next_back().map(|(_, e)| e).unwrap_or_else(|| GateError::Manifest("there is no update source".into()))
}

// ---- pub_date -----------------------------------------------------------------------------------------------------

/// Parse the `pub_date` the release tool writes: `YYYY-MM-DDTHH:MM:SSZ`, with an optional fractional second. Returns
/// Unix seconds. A non-UTC offset is refused: the tool never writes one, and accepting it would make the age bound
/// ambiguous.
pub fn parse_pub_date(s: &str) -> Option<i64> {
    let t = s.trim();
    let rest = t.strip_suffix('Z')?;
    let (date, time) = rest.split_once('T')?;
    let d: Vec<&str> = date.split('-').collect();
    if d.len() != 3 || d[0].len() != 4 || d[1].len() != 2 || d[2].len() != 2 {
        return None;
    }
    let year: i64 = d[0].parse().ok()?;
    let month: u32 = d[1].parse().ok()?;
    let day: u32 = d[2].parse().ok()?;
    if !(1..=12).contains(&month) || day == 0 || day > days_in_month(year, month) {
        return None;
    }
    let (hms, fraction) = match time.split_once('.') {
        Some((h, f)) => (h, Some(f)),
        None => (time, None),
    };
    if let Some(f) = fraction {
        if f.is_empty() || f.len() > 9 || !f.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
    }
    let parts: Vec<&str> = hms.split(':').collect();
    if parts.len() != 3 || parts.iter().any(|p| p.len() != 2) {
        return None;
    }
    let hour: i64 = parts[0].parse().ok()?;
    let minute: i64 = parts[1].parse().ok()?;
    let second: i64 = parts[2].parse().ok()?;
    if hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    Some(days_from_civil(year, month, day) * 86_400 + hour * 3_600 + minute * 60 + second)
}

fn is_leap(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap(y) => 29,
        2 => 28,
        _ => 0,
    }
}

/// Days since 1970-01-01 (Howard Hinnant's `days_from_civil`, valid for the years the manifest can carry).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = i64::from((m + 9) % 12);
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `SystemTime` now in Unix seconds, saturating at 0 for a clock before 1970.
pub fn now_unix() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

// ---- sources ------------------------------------------------------------------------------------------------------

/// One place the manifest (and, for a mirror, the package) may come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceSpec {
    /// The word the log and the card use: `github`, `pages`, or a mirror's own name.
    pub label: String,
    pub manifest_url: String,
    /// A mirror base applied to the package URL as `<base>/<official github url>`. `None` means "use the manifest's URL
    /// verbatim", i.e. GitHub. Pages must never carry a package base: it serves metadata only.
    pub package_base: Option<String>,
}

impl SourceSpec {
    /// The signature is served beside the manifest: `latest.json.minisig`.
    pub fn signature_url(&self) -> String {
        format!("{}{SIGNATURE_SUFFIX}", self.manifest_url)
    }

    /// Check the shape a fetch may use: `https` anywhere, or plain `http` to this machine only (a test server).
    pub fn validate(&self) -> Result<(), SourceError> {
        if !valid_manifest_url(&self.manifest_url) {
            return Err(SourceError::ManifestUrl(self.manifest_url.clone()));
        }
        if let Some(base) = &self.package_base {
            parse_package_base(base)?;
        }
        Ok(())
    }
}

/// The two sources a release build knows without any setting: the GitHub release asset (shape-compatible with
/// 0.1.5–0.1.7) and the signed copy on Pages.
pub fn default_sources(repo: &str) -> Vec<SourceSpec> {
    let mut v = Vec::new();
    let repo = repo.trim().trim_matches('/');
    if !repo.is_empty() {
        v.push(SourceSpec { label: "github".into(), manifest_url: format!("https://github.com/{repo}/releases/latest/download/{MANIFEST_FILE}"), package_base: None });
    }
    v.push(SourceSpec { label: "pages".into(), manifest_url: PAGES_MANIFEST_URL.into(), package_base: None });
    v
}

/// Why a source description is refused. Each one names the field, because the message goes into the settings error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceError {
    NotAnArray,
    TooMany,
    NotAnObject,
    ManifestUrl(String),
    PackageBase(String),
}

impl fmt::Display for SourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAnArray => write!(f, "the update sources must be a list"),
            Self::TooMany => write!(f, "there are more than 8 update sources"),
            Self::NotAnObject => write!(f, "an update source must be an object with a manifest URL"),
            Self::ManifestUrl(u) => write!(f, "{u:?} is not an https manifest address"),
            Self::PackageBase(u) => write!(f, "{u:?} is not an https mirror base"),
        }
    }
}

/// Read the `update_sources` setting: a list of URLs or of `{ "manifest": ..., "package_base": ..., "label": ... }`
/// objects. A string is a manifest address with no package mirror; an object may name the mirror base that serves the
/// package in the explicit `<base>/<official url>` shape.
pub fn sources_from_json(v: &Value) -> Result<Vec<SourceSpec>, SourceError> {
    let items = match v {
        Value::Array(a) => a.clone(),
        Value::String(s) if !s.trim().is_empty() => vec![Value::String(s.clone())],
        Value::String(_) | Value::Null => Vec::new(),
        _ => return Err(SourceError::NotAnArray),
    };
    if items.len() > 8 {
        return Err(SourceError::TooMany);
    }
    let mut out: Vec<SourceSpec> = Vec::new();
    for item in items {
        let spec = match item {
            Value::String(s) => SourceSpec { label: label_for(&s), manifest_url: s.trim().to_string(), package_base: None },
            Value::Object(o) => {
                let url = o.get("manifest").or_else(|| o.get("manifest_url")).or_else(|| o.get("url")).and_then(Value::as_str).unwrap_or("").trim().to_string();
                if url.is_empty() {
                    return Err(SourceError::NotAnObject);
                }
                let base = o.get("package_base").or_else(|| o.get("mirror")).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
                let label = o.get("label").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).unwrap_or_else(|| label_for(&url));
                SourceSpec { label, manifest_url: url, package_base: base }
            }
            _ => return Err(SourceError::NotAnObject),
        };
        spec.validate()?;
        let spec = SourceSpec { package_base: spec.package_base.as_deref().map(|b| parse_package_base(b)).transpose()?, ..spec };
        if out.iter().any(|s| s.manifest_url == spec.manifest_url) {
            continue;
        }
        out.push(spec);
    }
    Ok(out)
}

fn label_for(url: &str) -> String {
    let host = url.split("://").nth(1).and_then(|r| r.split('/').next()).unwrap_or("mirror");
    let host = host.trim().trim_matches('.');
    if host.is_empty() {
        "mirror".into()
    } else {
        host.to_string()
    }
}

/// `https` anywhere, or plain `http` to this machine only. The address must be a clean URL: a host, no credentials, no
/// whitespace or control characters, no backslashes.
pub fn valid_manifest_url(url: &str) -> bool {
    match url_scheme_and_host(url) {
        Some((scheme, host, _)) => match scheme {
            "https" => !host.is_empty(),
            "http" => is_loopback_host(host),
            _ => false,
        },
        None => false,
    }
}

/// The scheme, host and path of a clean URL, or `None` for credentials, a port, whitespace, a backslash or no host.
fn url_scheme_and_host(url: &str) -> Option<(&str, &str, &str)> {
    let url = url.trim();
    if url.is_empty() || url.chars().any(|c| c.is_control() || c.is_whitespace() || c == '\\') {
        return None;
    }
    let (scheme, rest) = url.split_once("://")?;
    if !matches!(scheme, "https" | "http") {
        return None;
    }
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let path = &rest[end..];
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    // A port is allowed for plain http (the test server on this machine); an https mirror needs the default port, so a
    // rewritten package address cannot hide a second service on another port.
    let (host, port) = if let Some(close) = authority.strip_prefix('[').and_then(|a| a.find(']')) {
        (&authority[..close + 2], authority[close + 2..].strip_prefix(':'))
    } else {
        match authority.rsplit_once(':') {
            Some((h, p)) if !h.contains(':') => (h, Some(p)),
            _ => (authority, None),
        }
    };
    if let Some(p) = port {
        if scheme != "http" || p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
    }
    let host_ok = host.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '[' | ']'));
    if !host_ok || host.starts_with('.') || host.contains("..") {
        return None;
    }
    if path.contains('?') || path.contains('#') {
        return None;
    }
    Some((scheme, host, path))
}

fn is_loopback_host(host: &str) -> bool {
    let h = host.trim_start_matches('[').trim_end_matches(']');
    h.eq_ignore_ascii_case("localhost") || h.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// Validate a package mirror base: `https`, a real host, no credentials or port, no query/fragment, no `..` segment.
/// Returns the normalised value without a trailing slash.
pub fn parse_package_base(base: &str) -> Result<String, SourceError> {
    let b = base.trim().trim_end_matches('/');
    let Some((scheme, host, path)) = url_scheme_and_host(b) else {
        return Err(SourceError::PackageBase(base.trim().to_string()));
    };
    if scheme != "https" || host.eq_ignore_ascii_case("github.com") {
        return Err(SourceError::PackageBase(base.trim().to_string()));
    }
    if path.split('/').any(|seg| seg == ".." || seg == ".") {
        return Err(SourceError::PackageBase(base.trim().to_string()));
    }
    if b.len() > 2048 {
        return Err(SourceError::PackageBase(b.to_string()));
    }
    Ok(b.to_string())
}

/// Why a package URL cannot be produced from a mirror base.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RewriteError {
    /// The manifest's URL is not this repository's GitHub release asset, so there is nothing a mirror may rewrite.
    NotOfficial { url: String },
    /// The mirror base itself is not acceptable.
    BadBase(String),
    /// The produced address is not the explicit `<base>/<official url>` shape after parsing.
    NotApproved { url: String },
}

impl fmt::Display for RewriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotOfficial { url } => write!(f, "{url} is not a release asset of this repository"),
            Self::BadBase(b) => write!(f, "{b:?} is not a usable https mirror base"),
            Self::NotApproved { url } => write!(f, "{url} is not an approved package address"),
        }
    }
}

/// The official GitHub asset URL every release manifest carries. It is the only shape a mirror may prefix.
fn official_asset_prefix(repo: &str) -> String {
    format!("https://github.com/{}/releases/download/", repo.trim().trim_matches('/'))
}

/// Apply a mirror base to the manifest's official package URL: `<base>/<official url>`. Both halves are validated and
/// the result is checked again; nothing is replaced by text search.
pub fn mirror_package_url(official: &str, base: &str, repo: &str) -> Result<String, RewriteError> {
    if !is_release_asset_url(official, repo) || !official.starts_with(&official_asset_prefix(repo)) {
        return Err(RewriteError::NotOfficial { url: official.to_string() });
    }
    let base = parse_package_base(base).map_err(|e| RewriteError::BadBase(e.to_string()))?;
    let url = format!("{base}/{official}");
    if !is_approved_package_url(&url, repo, std::slice::from_ref(&base)) {
        return Err(RewriteError::NotApproved { url });
    }
    Ok(url)
}

/// Whether `url` may be downloaded as this repository's package: the GitHub release asset itself, or the recomputed
/// `<approved base>/<official asset url>` shape. `bases` are the validated mirror bases from the configured sources.
pub fn is_approved_package_url(url: &str, repo: &str, bases: &[String]) -> bool {
    if is_release_asset_url(url, repo) {
        return true;
    }
    let Some((scheme, host, path)) = url_scheme_and_host(url) else { return false };
    if scheme != "https" {
        return false;
    }
    let prefix = official_asset_prefix(repo);
    for raw in bases {
        let Ok(base) = parse_package_base(raw) else { continue };
        let Some((_, base_host, base_path)) = url_scheme_and_host(&base) else { continue };
        if !host.eq_ignore_ascii_case(base_host) {
            continue;
        }
        let expected = format!("{}/{prefix}", base_path.trim_end_matches('/'));
        let Some(rest) = path.strip_prefix(&expected) else { continue };
        // The official asset URL carries the tag and the file name: exactly two more segments, both plain.
        let mut segs = rest.split('/');
        let (Some(tag), Some(file), None) = (segs.next(), segs.next(), segs.next()) else { continue };
        let plain = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+'));
        if !plain(tag) || !plain(file) {
            continue;
        }
        return true;
    }
    false
}

// ---- the Linux plan, through a mirror -----------------------------------------------------------------------------

/// Decide what to offer on Linux, applying a mirror base to the signed manifest's package URL when one is configured.
/// The sha256 and the size still come from the signed manifest and are checked by [`super::verify_file`] after the
/// download; this function only decides which address may be fetched.
pub fn plan_via(manifest: &Manifest, kind: PackageKind, current: &str, repo: &str, package_base: Option<&str>) -> Plan {
    if kind == PackageKind::Unmanaged {
        return Plan::Refuse(Refuse::Unmanaged);
    }
    let Some(entry) = manifest.linux.as_ref().and_then(|l| l.for_kind(kind)) else {
        return Plan::Refuse(Refuse::NoEntry);
    };
    let newer = match super::is_newer(&entry.version, current) {
        Ok(n) => n,
        Err(_) => return Plan::Refuse(Refuse::BadVersion),
    };
    if !newer {
        return Plan::UpToDate { version: entry.version.clone() };
    }
    if !is_https_url(&entry.url) {
        return Plan::Refuse(Refuse::NotHttps);
    }
    if !is_release_asset_url(&entry.url, repo) {
        return Plan::Refuse(Refuse::NotReleaseHost);
    }
    let url = match package_base {
        None => entry.url.clone(),
        Some(base) => match mirror_package_url(&entry.url, base, repo) {
            Ok(u) => u,
            Err(_) => return Plan::Refuse(Refuse::NotReleaseHost),
        },
    };
    let approved_bases: Vec<String> = match package_base {
        Some(b) => vec![b.to_string()],
        None => Vec::new(),
    };
    if !is_approved_package_url(&url, repo, &approved_bases) {
        return Plan::Refuse(Refuse::NotReleaseHost);
    }
    let Some(file) = asset_file_name(&url, kind) else {
        return Plan::Refuse(Refuse::BadFileName);
    };
    let entry = LinuxEntry { url, ..entry.clone() };
    match kind {
        PackageKind::AppImage => Plan::AppImage { entry, file },
        PackageKind::Deb => Plan::Deb { command: super::deb_command(&file), entry, file },
        PackageKind::Unmanaged => Plan::Refuse(Refuse::Unmanaged),
    }
}

#[cfg(test)]
mod tests;
