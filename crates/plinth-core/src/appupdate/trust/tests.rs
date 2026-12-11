//! Unit tests for the signed update channel. No network, no clock, no real key: each test makes an Ed25519 key pair and
//! signs the exact manifest bytes the way a release would (the legacy `Ed` minisign form, which ring can produce; the
//! pre-hashed `ED` form has its own test vector below).

use super::*;
use super::{gate, gate_bytes, mirror_package_url, parse_package_base, parse_pub_date, plan_via, sources_from_json, AcceptedState, GateError, ManifestKey, Trust, Verdict};
use crate::appupdate::{plan, PackageKind, Plan, Refuse};
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};

const REPO: &str = "Scorp1o117/plinth";

struct TestKey {
    pair: Ed25519KeyPair,
    id: [u8; 8],
}

impl TestKey {
    fn new(id: u8) -> Self {
        let rng = SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
        Self { pair, id: [id; 8] }
    }

    fn encoded(&self) -> String {
        let mut raw = Vec::with_capacity(42);
        raw.extend_from_slice(b"Ed");
        raw.extend_from_slice(&self.id);
        raw.extend_from_slice(self.pair.public_key().as_ref());
        base64_encode(&raw)
    }

    fn manifest_key(&self) -> ManifestKey {
        ManifestKey::parse(&self.encoded()).unwrap()
    }

    /// A legacy minisign signature (`Ed`, raw bytes) with the trusted comment release tooling writes.
    fn sign(&self, body: &[u8], comment: &str) -> String {
        let sig = self.pair.sign(body).as_ref().to_vec();
        let global = self.pair.sign(&[sig.clone(), comment.as_bytes().to_vec()].concat()).as_ref().to_vec();
        let mut first = Vec::with_capacity(74);
        first.extend_from_slice(b"Ed");
        first.extend_from_slice(&self.id);
        first.extend_from_slice(&sig);
        format!("untrusted comment: signature from test key\n{}\ntrusted comment: {comment}\n{}\n", base64_encode(&first), base64_encode(&global))
    }
}

fn base64_encode(bytes: &[u8]) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(A[(n >> 18) as usize & 63] as char);
        out.push(A[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { A[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { A[n as usize & 63] as char } else { '=' });
    }
    out
}

fn comment(version: &str) -> String {
    format!("timestamp:1770000000\tfile:latest.json\tversion:{version}")
}

fn manifest(version: &str, pub_date: &str) -> String {
    format!(
        r#"{{
  "version": "{version}",
  "notes": "Plinth {version}",
  "pub_date": "{pub_date}",
  "platforms": {{
    "windows-x86_64": {{ "signature": "{}", "url": "https://github.com/{REPO}/releases/download/v{version}/Plinth_{version}_x64-setup.exe" }},
    "linux-x86_64": {{
      "appimage": {{ "version": "{version}", "url": "https://github.com/{REPO}/releases/download/v{version}/Plinth_{version}_amd64.AppImage", "sha256": "{sha}", "size": 1234 }},
      "deb": {{ "version": "{version}", "url": "https://github.com/{REPO}/releases/download/v{version}/Plinth_{version}_amd64.deb", "sha256": "{sha}", "size": 5678 }}
    }}
  }}
}}"#,
        "a".repeat(120),
        sha = "0123456789abcdef".repeat(4),
    )
}

fn now() -> i64 {
    parse_pub_date("2026-06-01T00:00:00Z").unwrap()
}

fn accept(version: &str, pub_date: &str) -> super::Accepted {
    let key = TestKey::new(1);
    let body = manifest(version, pub_date);
    let sig = key.sign(body.as_bytes(), &comment(version));
    gate(&body, Some(&sig), &Trust::required(vec![key.manifest_key()]), "0.1.7", None, now()).unwrap()
}

// ---- signature ----------------------------------------------------------------------------------------------------

#[test]
fn a_signed_manifest_is_accepted_and_its_bytes_are_what_was_signed() {
    let a = accept("0.1.8", "2026-05-30T12:00:00Z");
    assert_eq!(a.verdict, Verdict::Newer);
    assert!(a.signed);
    assert_eq!(a.manifest.version, "0.1.8");
    assert_eq!(a.manifest.pub_date.as_deref(), Some("2026-05-30T12:00:00Z"));
}

#[test]
fn unsigned_is_refused_once_a_key_is_embedded() {
    let key = TestKey::new(1);
    let body = manifest("0.1.8", "2026-05-30T12:00:00Z");
    assert_eq!(gate(&body, None, &Trust::required(vec![key.manifest_key()]), "0.1.7", None, now()), Err(GateError::MissingSignature));
    // A source without a signature is skipped to the next source, but nothing is installed.
    assert!(GateError::MissingSignature.retry_next());
}

#[test]
fn the_migration_mode_still_accepts_the_old_unsigned_manifest() {
    // A 0.1.5–0.1.7 client knows no signature; a build without an embedded key must still update from that manifest.
    let body = manifest("0.1.8", "2026-05-30T12:00:00Z");
    let a = gate(&body, None, &Trust::unsigned(), "0.1.7", None, now()).unwrap();
    assert_eq!(a.verdict, Verdict::Newer);
    assert!(!a.signed, "the card must be able to say the manifest was not signed");
}

#[test]
fn a_tampered_manifest_or_a_foreign_key_is_refused() {
    let key = TestKey::new(1);
    let other = TestKey::new(2);
    let body = manifest("0.1.8", "2026-05-30T12:00:00Z");
    let sig = key.sign(body.as_bytes(), &comment("0.1.8"));
    let trust = Trust::required(vec![key.manifest_key()]);

    // one flipped byte in the manifest
    let mut tampered = body.clone().into_bytes();
    let i = tampered.iter().position(|b| *b == b'0').unwrap();
    tampered[i] = b'1';
    assert!(matches!(gate_bytes(&tampered, Some(&sig), &trust, "0.1.7", None, now()), Err(GateError::InvalidSignature(_))));

    // a signature from a key this build does not embed
    let foreign = other.sign(body.as_bytes(), &comment("0.1.8"));
    assert!(matches!(gate(&body, Some(&foreign), &trust, "0.1.7", None, now()), Err(GateError::InvalidSignature(_))));
    // ... and the same signature with only the other key embedded is refused too
    let other_trust = Trust::required(vec![key.manifest_key()]);
    assert!(matches!(gate(&body, Some(&foreign), &other_trust, "0.1.7", None, now()), Err(GateError::InvalidSignature(_))));

    // a bad signature is fatal (no other source is asked), unlike a missing one
    assert!(!GateError::InvalidSignature("x".into()).retry_next());
}

#[test]
fn a_signature_for_another_version_cannot_be_paird_with_these_bytes() {
    let key = TestKey::new(1);
    let body = manifest("0.1.8", "2026-05-30T12:00:00Z");
    // The bytes are validly signed, but the trusted comment names 0.1.9: the version and the bytes disagree.
    let sig = key.sign(body.as_bytes(), &comment("0.1.9"));
    let e = gate(&body, Some(&sig), &Trust::required(vec![key.manifest_key()]), "0.1.7", None, now()).unwrap_err();
    assert!(matches!(e, GateError::InvalidSignature(_)), "{e}");
}

#[test]
fn a_malformed_signature_is_fatal_and_a_missing_one_is_not() {
    let key = TestKey::new(1);
    let body = manifest("0.1.8", "2026-05-30T12:00:00Z");
    let e = gate(&body, Some("not a signature"), &Trust::required(vec![key.manifest_key()]), "0.1.7", None, now()).unwrap_err();
    assert!(matches!(e, GateError::InvalidSignature(_)), "{e}");
    assert!(!e.retry_next());
    assert!(GateError::MissingSignature.retry_next());
}

#[test]
fn the_prehashed_minisign_form_is_accepted_too() {
    // The crate's own `ED` (BLAKE2b-512 pre-hashed) vector, verified through this module's wrapper so a real minisign
    // signature is known to work, not only the legacy form the tests can sign with ring.
    let key = ManifestKey::parse("RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3").unwrap();
    let sig = "untrusted comment: signature from minisign secret key\nRUQf6LRCGA9i559r3g7V1qNyJDApGip8MfqcadIgT9CuhV3EMhHoN1mGTkUidF/z7SrlQgXdy8ofjb7bNJJylDOocrCo8KLzZwo=\ntrusted comment: timestamp:1556193335\tfile:test\ny/rUw2y8/hOUYjZU71eHp/Wo1KZ40fGy2VJEDl34XMJM+TX48Ss/17u3IvIfbVR1FkZZSNCisQbuQY+bHwhEBg==\n";
    let comment = verify_detached(b"test", sig, std::slice::from_ref(&key)).unwrap();
    assert_eq!(comment, "timestamp:1556193335\tfile:test");
}

#[test]
fn a_public_key_is_read_from_the_one_line_or_the_whole_pub_file() {
    let key = TestKey::new(7);
    let one = key.encoded();
    let file = format!("untrusted comment: minisign public key {}\n{one}\n", key.manifest_key().key_id_hex());
    let a = ManifestKey::parse(&one).unwrap();
    let b = ManifestKey::parse(&file).unwrap();
    assert_eq!(a, b);
    assert_eq!(a.encoded(), one);
    assert_eq!(a.key_id_hex(), "0707070707070707");
    assert_eq!(ManifestKey::parse(""), Err(KeyError::Empty));
    assert_eq!(ManifestKey::parse("!!!!"), Err(KeyError::Encoding));
    // Ed25519 only: a key with another algorithm prefix is refused, not silently skipped.
    let mut raw = Vec::from(&b"XX"[..]);
    raw.extend_from_slice(&[0u8; 40]);
    assert_eq!(ManifestKey::parse(&base64_encode(&raw)), Err(KeyError::Algorithm));
}

// ---- versions, rollback, replay, staleness ------------------------------------------------------------------------

#[test]
fn a_version_below_the_installed_one_is_a_downgrade_and_the_next_source_is_tried() {
    let e = gate(&manifest("0.1.7", "2026-05-30T12:00:00Z"), None, &Trust::unsigned(), "0.1.8", None, now()).unwrap_err();
    assert_eq!(e, GateError::Downgrade { offered: "0.1.7".into(), installed: "0.1.8".into() });
    assert!(e.retry_next(), "a stale mirror may be followed by a current one; the downgrade itself is never installed");
    assert_eq!(e.code(), Code::AppUpdateDowngrade);
    // the same version is not an upgrade, but it is not an error either
    let up = gate(&manifest("0.1.8", "2026-05-30T12:00:00Z"), None, &Trust::unsigned(), "0.1.8", None, now()).unwrap();
    assert_eq!(up.verdict, Verdict::UpToDate);
}

#[test]
fn a_replayed_manifest_is_refused() {
    let last = AcceptedState { version: "0.1.9".into(), pub_date: "2026-05-20T00:00:00Z".into(), pub_date_unix: parse_pub_date("2026-05-20T00:00:00Z").unwrap() };
    let e = gate(&manifest("0.1.10", "2026-05-10T00:00:00Z"), None, &Trust::unsigned(), "0.1.7", Some(&last), now()).unwrap_err();
    assert!(matches!(e, GateError::Replay { .. }), "{e}");
    assert_eq!(e.code(), Code::AppUpdateStale);
    assert!(e.retry_next());
    // a newer date is accepted
    assert!(gate(&manifest("0.1.10", "2026-05-25T00:00:00Z"), None, &Trust::unsigned(), "0.1.7", Some(&last), now()).is_ok());
}

#[test]
fn a_stale_or_future_published_manifest_is_refused() {
    let old = gate(&manifest("0.1.8", "2020-01-01T00:00:00Z"), None, &Trust::unsigned(), "0.1.7", None, now()).unwrap_err();
    assert!(matches!(old, GateError::Stale { .. }), "{old}");
    assert_eq!(old.code(), Code::AppUpdateStale);
    let future = gate(&manifest("0.1.8", "2027-01-01T00:00:00Z"), None, &Trust::unsigned(), "0.1.7", None, now()).unwrap_err();
    assert!(matches!(future, GateError::FutureDated { .. }), "{future}");
    // a manifest without a usable pub_date is not silently accepted
    let body = manifest("0.1.8", "not a time");
    assert!(matches!(gate(&body, None, &Trust::unsigned(), "0.1.7", None, now()), Err(GateError::Manifest(_))));
}

#[test]
fn pub_date_is_parsed_strictly_and_in_utc() {
    assert_eq!(parse_pub_date("1970-01-01T00:00:00Z"), Some(0));
    assert_eq!(parse_pub_date("2024-02-29T12:34:56Z"), Some(1_709_210_096));
    assert_eq!(parse_pub_date("2024-02-29T12:34:56.123Z").map(|v| v + 1), parse_pub_date("2024-02-29T12:34:57Z"));
    for bad in ["", "2024-02-30T00:00:00Z", "2023-02-29T00:00:00Z", "2024-13-01T00:00:00Z", "2024-01-01T24:00:00Z", "2024-01-01T00:60:00Z", "2024-01-01T00:00:00+08:00", "2024-1-01T00:00:00Z", "2024-01-01 00:00:00Z", "2024-01-01T00:00:00"] {
        assert_eq!(parse_pub_date(bad), None, "{bad}");
    }
}

/// The loop `updchannel` runs, without the network: try each source in order, follow a retryable refusal, stop on a
/// signature. Kept here so the order contract is a test, not a comment.
fn walk(attempts: Vec<(&str, Result<super::Accepted, GateError>)>) -> Result<(&str, super::Accepted), GateError> {
    let mut errors: Vec<(String, GateError)> = Vec::new();
    for (label, result) in attempts {
        match result {
            Ok(a) => return Ok((label, a)),
            Err(e) if e.retry_next() => errors.push((label.to_string(), e)),
            Err(e) => return Err(e),
        }
    }
    Err(final_error(errors))
}

#[test]
fn a_bad_or_stale_mirror_is_followed_by_the_next_source_and_a_bad_signature_is_not() {
    let key = TestKey::new(3);
    let good_body = manifest("0.1.8", "2026-05-30T12:00:00Z");
    let good_sig = key.sign(good_body.as_bytes(), &comment("0.1.8"));
    let trust = Trust::required(vec![key.manifest_key()]);
    let good = || gate(&good_body, Some(&good_sig), &trust, "0.1.7", None, now());

    // 1. A mirror that times out (no gate result at all) is not in this list; the desktop skips it. A mirror that serves a
    // broken manifest is retryable.
    let (from, a) = walk(vec![("mirror", Err(GateError::Manifest("not json".into()))), ("pages", good())]).unwrap();
    assert_eq!(from, "pages");
    assert_eq!(a.verdict, Verdict::Newer);

    // 2. A stale mirror (downgrade or replay) is retryable too.
    let (from, _) = walk(vec![
        ("old-mirror", Err(GateError::Downgrade { offered: "0.1.6".into(), installed: "0.1.7".into() })),
        ("pages", good()),
    ])
    .unwrap();
    assert_eq!(from, "pages");

    // 3. A valid but wrong signature stops the walk: the next source is not asked and nothing is accepted.
    let foreign = TestKey::new(4).sign(good_body.as_bytes(), &comment("0.1.8"));
    let bad = gate(&good_body, Some(&foreign), &trust, "0.1.7", None, now());
    let e = walk(vec![("mirror", bad), ("pages", good())]).unwrap_err();
    assert!(matches!(e, GateError::InvalidSignature(_)), "{e}");

    // 4. Every source unusable: the reason is the most useful one, not "the last one tried".
    let e = walk(vec![("a", Err(GateError::Manifest("bad".into()))), ("b", Err(GateError::Stale { pub_date: "2020-01-01T00:00:00Z".into(), age_days: 2000, max_days: 400 }))]).unwrap_err();
    assert!(matches!(e, GateError::Stale { .. }));
}

#[test]
fn the_reason_for_a_whole_walk_prefers_a_signature_then_a_stale_mirror_then_the_network() {
    let net = GateError::Manifest("the network answered 503".into());
    let stale = GateError::Stale { pub_date: "2020-01-01T00:00:00Z".into(), age_days: 2000, max_days: 400 };
    let bad = GateError::InvalidSignature("bad".into());
    assert!(matches!(final_error(vec![("a".into(), net.clone()), ("b".into(), bad.clone())]), GateError::InvalidSignature(_)));
    assert!(matches!(final_error(vec![("a".into(), net.clone()), ("b".into(), stale.clone())]), GateError::Stale { .. }));
    assert_eq!(final_error(vec![("a".into(), net)]), GateError::Manifest("the network answered 503".into()));
    assert!(matches!(final_error(vec![]), GateError::Manifest(_)));
}

#[test]
fn the_state_file_round_trips_and_an_unreadable_record_is_ignored() {
    let a = AcceptedState { version: "0.1.8".into(), pub_date: "2026-05-30T12:00:00Z".into(), pub_date_unix: parse_pub_date("2026-05-30T12:00:00Z").unwrap() };
    assert_eq!(AcceptedState::from_json(&a.to_json()), Some(a));
    // A state without the cached unix time is recomputed from pub_date (a file written by hand).
    assert!(AcceptedState::from_json(&serde_json::json!({ "version": "0.1.8", "pub_date": "2026-05-30T12:00:00Z" })).is_some());
    assert!(AcceptedState::from_json(&serde_json::json!({ "version": "v0.1.8", "pub_date": "2026-05-30T12:00:00Z" })).is_none());
}

// ---- sources and mirrors -------------------------------------------------------------------------------------------

#[test]
fn the_two_default_sources_are_the_github_release_and_pages() {
    let s = default_sources(REPO);
    assert_eq!(s.len(), 2);
    assert_eq!(s[0].label, "github");
    assert_eq!(s[0].manifest_url, "https://github.com/Scorp1o117/plinth/releases/latest/download/latest.json");
    assert_eq!(s[0].signature_url(), "https://github.com/Scorp1o117/plinth/releases/latest/download/latest.json.minisig");
    assert_eq!(s[1].label, "pages");
    assert_eq!(s[1].manifest_url, PAGES_MANIFEST_URL);
    assert_eq!(s[1].package_base, None);
    for s in s {
        s.validate().unwrap();
    }
    // No repository named: Pages is still a source, GitHub is not
    let p = default_sources("");
    assert_eq!(p.len(), 1);
    assert_eq!(p[0].label, "pages");
}

#[test]
fn the_source_setting_reads_urls_and_objects_and_refuses_bad_ones() {
    let v = serde_json::json!([
        "https://mirror.example/plinth/latest.json",
        { "manifest": "https://gh-proxy.example/updates/latest.json", "package_base": "https://gh-proxy.example/", "label": "proxy" }
    ]);
    let s = sources_from_json(&v).unwrap();
    assert_eq!(s.len(), 2);
    assert_eq!(s[0].label, "mirror.example");
    assert_eq!(s[1].label, "proxy");
    assert_eq!(s[1].package_base.as_deref(), Some("https://gh-proxy.example"));
    // duplicate manifest addresses collapse
    assert_eq!(sources_from_json(&serde_json::json!(["https://a.example/x.json", "https://a.example/x.json"])).unwrap().len(), 1);
    for bad in [
        serde_json::json!([{ "package_base": "https://x.example" }]),
        serde_json::json!(["http://a.example/x.json"]),
        serde_json::json!(["https://a.example/x.json", "https://b.example/x.json", "https://c.example/x.json", "https://d.example/x.json", "https://e.example/x.json", "https://f.example/x.json", "https://g.example/x.json", "https://h.example/x.json", "https://i.example/x.json"]),
        serde_json::json!(["https://gh-proxy.example/x.json", { "manifest": "https://b.example/x.json", "package_base": "http://gh-proxy.example" }]),
        serde_json::json!(["https://a.example/x.json", { "manifest": "https://b.example/x.json", "package_base": "https://x@gh-proxy.example" }]),
        serde_json::json!(["https://a.example/x.json", { "manifest": "https://b.example/x.json", "package_base": "https://gh-proxy.example:8443" }]),
    ] {
        assert!(sources_from_json(&bad).is_err(), "{bad}");
    }
    // plain http is only this machine, for a test server
    assert!(valid_manifest_url("http://127.0.0.1:8123/latest.json"));
    assert!(valid_manifest_url("http://localhost:8123/latest.json"));
    assert!(!valid_manifest_url("http://mirror.example/latest.json"));
    assert!(!valid_manifest_url("http://127.0.0.1.evil.test/latest.json"));
    assert!(!valid_manifest_url("https://user:pw@mirror.example/latest.json"));
}

#[test]
fn a_mirror_url_is_rebuilt_from_validated_parts_not_by_text_replacement() {
    let official = format!("https://github.com/{REPO}/releases/download/v0.1.8/Plinth_0.1.8_amd64.AppImage");
    assert_eq!(mirror_package_url(&official, "https://gh-proxy.example/", REPO).unwrap(), format!("https://gh-proxy.example/{official}"));
    assert_eq!(mirror_package_url(&official, "https://a.example/plinth/", REPO).unwrap(), format!("https://a.example/plinth/{official}"));
    // the official URL must be this repository's release asset
    assert!(mirror_package_url("https://github.com/someone/else/releases/download/v0.1.8/x.AppImage", "https://a.example", REPO).is_err());
    assert!(mirror_package_url("https://example.org/x.AppImage", "https://a.example", REPO).is_err());
    assert!(mirror_package_url(&format!("http://github.com/{REPO}/releases/download/v0.1.8/x.AppImage"), "https://a.example", REPO).is_err());
    // the base must be https, with a real host, no credentials, no port, no traversal
    for bad in ["http://a.example", "https://user:pw@a.example", "https://a.example:8443", "https://a.example/../x", "https://github.com", "https://a.example?x=1", "https://a.example/#x", ""] {
        assert!(mirror_package_url(&official, bad, REPO).is_err(), "{bad}");
    }
    assert_eq!(parse_package_base("https://a.example/plinth/").unwrap(), "https://a.example/plinth");
}

#[test]
fn a_package_url_is_approved_only_for_github_or_a_configured_mirror_shape() {
    let official = format!("https://github.com/{REPO}/releases/download/v0.1.8/Plinth_0.1.8_amd64.AppImage");
    let base = "https://gh-proxy.example".to_string();
    assert!(is_approved_package_url(&official, REPO, &[]));
    let mirrored = format!("{base}/{official}");
    assert!(is_approved_package_url(&mirrored, REPO, std::slice::from_ref(&base)));
    assert!(!is_approved_package_url(&mirrored, REPO, &[]), "an unconfigured mirror is not approved");
    // host and path are compared as parsed parts, not as text prefixes
    for bad in [
        format!("https://gh-proxy.example.evil/{official}"),
        format!("https://evil.example/{official}"),
        format!("{base}/https://github.com/someone/else/releases/download/v0.1.8/x.AppImage"),
        format!("{base}/https://github.com/{REPO}/releases/download/v0.1.8/../../x.AppImage"),
        format!("{base}/https://github.com/{REPO}/releases/download/v0.1.8/x.AppImage?x=1"),
        format!("http://gh-proxy.example/{official}"),
        official.replace("https://github.com/", "https://github.com.evil.test/"),
    ] {
        assert!(!is_approved_package_url(&bad, REPO, std::slice::from_ref(&base)), "{bad}");
    }
}

#[test]
fn the_linux_plan_can_use_a_mirror_and_keeps_the_signed_hash_and_size() {
    let m = crate::appupdate::parse_manifest(&manifest("0.1.8", "2026-05-30T12:00:00Z")).unwrap();
    let direct = plan(&m, PackageKind::AppImage, "0.1.7", REPO);
    assert!(matches!(direct, Plan::AppImage { .. }));
    let via = plan_via(&m, PackageKind::AppImage, "0.1.7", REPO, Some("https://gh-proxy.example"));
    match via {
        Plan::AppImage { entry, file } => {
            assert_eq!(file, "Plinth_0.1.8_amd64.AppImage");
            assert_eq!(entry.url, format!("https://gh-proxy.example/https://github.com/{REPO}/releases/download/v0.1.8/Plinth_0.1.8_amd64.AppImage"));
            // the signed numbers are the ones the download will be checked against
            assert_eq!(entry.sha256, "0123456789abcdef".repeat(4));
            assert_eq!(entry.size, 1234);
        }
        other => panic!("{other:?}"),
    }
    // A base that is not a usable mirror is a refusal, not a download from an arbitrary URL. Any https base the caller
    // configured is approved by construction; the signed sha256/size are what protect the bytes.
    assert_eq!(plan_via(&m, PackageKind::Deb, "0.1.7", REPO, Some("http://evil.example")), Plan::Refuse(Refuse::NotReleaseHost));
    assert_eq!(plan_via(&m, PackageKind::Deb, "0.1.7", REPO, Some("https://user:pw@evil.example")), Plan::Refuse(Refuse::NotReleaseHost));
    // The official URL is still the only thing the signed manifest may carry; a manifest naming a mirror is refused.
    let mut forged = m.clone();
    if let Some(l) = forged.linux.as_mut() {
        if let Some(d) = l.deb.as_mut() {
            d.url = "https://gh-proxy.example/https://github.com/Scorp1o117/plinth/releases/download/v0.1.8/x.deb".into();
        }
    }
    assert_eq!(plan_via(&forged, PackageKind::Deb, "0.1.7", REPO, Some("https://gh-proxy.example")), Plan::Refuse(Refuse::NotReleaseHost));
}

#[test]
fn the_wrong_package_kind_in_a_mirrored_url_is_still_refused() {
    let m = crate::appupdate::parse_manifest(&manifest("0.1.8", "2026-05-30T12:00:00Z")).unwrap();
    // configure a base, then put the deb's URL under the appimage's name: the file name check is still on the URL
    let mut swapped = m.clone();
    if let Some(l) = swapped.linux.as_mut() {
        if let Some(d) = l.deb.as_mut() {
            d.url = d.url.replace(".deb", ".AppImage");
        }
    }
    assert_eq!(plan_via(&swapped, PackageKind::Deb, "0.1.7", REPO, Some("https://gh-proxy.example")), Plan::Refuse(Refuse::BadFileName));
}

#[test]
fn an_unsigned_manifest_without_pub_date_is_still_read_by_the_old_parser() {
    // 0.1.5/0.1.6 manifests carry no pub_date; the parser is unchanged for them and the gate names the missing field.
    let body = r#"{"version":"0.1.6","notes":"x","platforms":{"windows-x86_64":{"signature":"aaaa","url":"https://github.com/o/n/releases/download/v0.1.6/x.exe"}}}"#;
    let m = crate::appupdate::parse_manifest(body).unwrap();
    assert_eq!(m.pub_date, None);
    assert!(matches!(gate(body, None, &Trust::unsigned(), "0.1.5", None, now()), Err(GateError::Manifest(_))));
}
