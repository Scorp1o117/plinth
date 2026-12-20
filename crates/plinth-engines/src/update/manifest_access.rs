//! Exercise the two updater accessors through the real verifier and HTTP client.
use super::{GithubClient, SignedManifest, Updater};
use crate::engine_manifest::{Doc, Problem, Trust, TrustedManifest, ASSET_PATH};
use crate::library::Library;
use std::sync::{Arc, Mutex};

fn fixture(name: &str) -> Vec<u8> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/engine-manifest");
    std::fs::read(dir.join(name)).unwrap()
}

// A fixture load must fetch exactly the document and its detached signature, in order.
async fn exercise(files: &'static [&'static str], check: impl FnOnce(Updater) + Send + 'static) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = requests.clone();
    let app = axum::Router::new().fallback(move |req: axum::extract::Request| {
        let mut log = seen.lock().unwrap();
        let n = log.len();
        log.push(format!("{} {}", req.method(), req.uri()));
        let name = files.get(n / 2).map(|file| {
            match (n % 2, *file) {
                (0, _) => file.to_string(),
                // Serve the changed document with the original document's signature.
                (_, "tampered.json") => "engine-manifest.json.minisig".to_owned(),
                _ => format!("{file}.minisig"),
            }
        });
        async move { name.map_or_else(Vec::new, |file| fixture(&file)) }
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    tokio::task::spawn_blocking(move || {
        let tmp = tempfile::tempdir().unwrap();
        let lib = Library::new(tmp.path());
        let gh = GithubClient::new(&lib, &[], None).unwrap().for_manifest_test(address);
        check(Updater::new(lib, &[], None).unwrap().with_github(gh));
    })
    .await
    .unwrap();
    server.abort();
    let expected: Vec<_> = files
        .iter()
        .flat_map(|_| [format!("GET /{ASSET_PATH}"), format!("GET /{ASSET_PATH}.minisig")])
        .collect();
    assert_eq!(*requests.lock().unwrap(), expected);
}

// Only the fixture verifier is configured here. The default updater must refuse these signatures.
fn use_fixture_key(updater: &Updater) {
    let public = include_str!("../../tests/fixtures/engine-manifest/keys/test-key-a.pub");
    let trust = Trust::with_keys(&[public.lines().nth(1).unwrap()]);
    assert_eq!(trust.key_ids().len(), 1);
    *updater.manifest_trust.lock().unwrap() = Some(trust);
}

fn same_load(display: SignedManifest, verified: TrustedManifest, sequence: u64) {
    assert_eq!(verified.sequence(), sequence);
    assert_eq!(display.doc.as_ref(), Some(verified.doc()));
    assert!(verified.via().is_some());
    assert_eq!(display.via.as_deref(), verified.via());
    assert_eq!(display.notes.as_slice(), verified.notes());
    assert!(display.problem.is_none());
}

#[tokio::test]
async fn override_never_yields_a_trusted_manifest_in_either_order() {
    for display_first in [true, false] {
        exercise(&[], move |u| {
            let mut doc = Doc::parse(&fixture("engine-manifest.json")).unwrap();
            doc.sequence += 100;
            let u = u.with_signed_manifest(doc.clone());
            let display = || assert_eq!(u.signed_manifest().doc.as_ref(), Some(&doc));
            let reject = || {
                assert!(matches!(u.trusted_manifest(), Err(Problem::Malformed(s)) if s.contains("override")));
            };
            if display_first {
                display();
                reject();
            } else {
                reject();
                display();
            }
            reject();
            assert!(u.manifest_trust.lock().unwrap().is_none());
        })
        .await;
    }
}

#[tokio::test]
async fn override_cannot_reuse_a_previously_verified_cache() {
    exercise(&["engine-manifest.json"], |u| {
        use_fixture_key(&u);
        let mut doc = u.trusted_manifest().unwrap().into_doc();
        doc.sequence += 100;
        let u = u.with_signed_manifest(doc.clone());
        assert_eq!(u.signed_manifest().doc.as_ref(), Some(&doc));
        assert!(matches!(u.trusted_manifest(), Err(Problem::Malformed(s)) if s.contains("override")));
    })
    .await;
}

#[tokio::test]
async fn both_orders_share_one_verified_load() {
    for display_first in [true, false] {
        exercise(&["engine-manifest.json"], move |u| {
            use_fixture_key(&u);
            if display_first {
                let display = u.signed_manifest();
                same_load(display, u.trusted_manifest().unwrap(), 7);
            } else {
                let verified = u.trusted_manifest().unwrap();
                same_load(u.signed_manifest(), verified, 7);
            }
        })
        .await;
    }
}

#[tokio::test]
async fn refresh_keeps_rotation_and_replay_state_without_reusing_stale_success() {
    exercise(&["rotation.json", "signed-by-other-key.json", "engine-manifest.json"], |u| {
        use_fixture_key(&u);
        assert_eq!(u.trusted_manifest().unwrap().sequence(), 8);
        let keys = u.manifest_keys();
        assert_eq!(keys.len(), 2);
        u.clear_check_cache();
        assert_eq!(u.manifest_keys(), keys);
        same_load(u.signed_manifest(), u.trusted_manifest().unwrap(), 9);
        u.clear_check_cache();
        let err = u.trusted_manifest().unwrap_err();
        assert!(matches!(&err, Problem::Unreachable(notes) if notes.iter().any(|s| s.contains("#7") && s.contains("#9"))));
        let display = u.signed_manifest();
        assert!(display.doc.is_none());
        assert_eq!(display.problem, Some(err));
        assert_eq!(u.manifest_trust.lock().unwrap().as_ref().unwrap().sequence(), 9);
    })
    .await;
}

#[tokio::test]
async fn failed_signature_cannot_be_promoted_from_either_accessor() {
    for display_first in [true, false] {
        exercise(&["tampered.json"], move |u| {
            use_fixture_key(&u);
            let (display, err) = if display_first {
                (u.signed_manifest(), u.trusted_manifest().unwrap_err())
            } else {
                let err = u.trusted_manifest().unwrap_err();
                (u.signed_manifest(), err)
            };
            assert!(display.doc.is_none() && display.stops_the_walk());
            assert_eq!(display.problem, Some(err));
            assert_eq!(u.manifest_trust.lock().unwrap().as_ref().unwrap().sequence(), 0);
        })
        .await;
    }
}

#[tokio::test]
async fn default_updater_rejects_the_fixture_key() {
    exercise(&["engine-manifest.json"], |u| {
        assert!(matches!(u.trusted_manifest(), Err(Problem::Signature(s)) if s.contains("does not trust")));
        assert!(u.signed_manifest().doc.is_none());
    })
    .await;
}
