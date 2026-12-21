use super::super::super::super::{gate::Gate, remove, save, KeyRef, Save};
use super::*;
use std::cell::Cell;
use std::future::{ready, Ready};
use std::sync::Arc;

const WAIT: Duration = Duration::from_secs(2);
const KEY: &str = "synthetic-list-only";
const BASE: &str = "https://fixture.invalid/tenant/v1/";
const URL: &str = "https://fixture.invalid/tenant/v1/models";

pub(super) fn fixture(base: &str, key: &str, run: impl FnOnce(&Arc<Session>, &str)) {
    let dir = tempfile::tempdir().unwrap();
    let session = Arc::new(Session {
        generation: tokio::sync::watch::channel(0).0,
        gate: Gate::new(dir.path(), "SyntheticOnly/list").unwrap(),
        store: Default::default(),
    });
    let profile = session
        .locked(|store| {
            save(
                store,
                Save {
                    base_url: base.into(),
                    model: "Bound".into(),
                    api_key: key.into(),
                    previous_ref: None,
                },
                "a".repeat(43),
            )
        })
        .unwrap();
    run(&session, &profile.key_ref);
}

pub(super) fn never(_: reqwest::Client, _: reqwest::Request) -> Ready<Result<(u16, Vec<u8>)>> {
    panic!("unexpected connection attempt")
}

#[test]
fn one_explicit_bodyless_get_uses_only_the_saved_slot() {
    for (base, url) in [
        (BASE, URL),
        ("https://fixture.invalid", "https://fixture.invalid/v1/models"),
    ] {
        fixture(base, KEY, |s, id| {
            let calls = &Cell::new(0);
            let listing = s.prepare_models(id).unwrap();
            let result = listing
                .run(
                    |shown| shown == url,
                    WAIT,
                    |_, req| async move {
                        calls.set(calls.get() + 1);
                        assert_eq!(req.method(), reqwest::Method::GET);
                        assert_eq!(req.url().as_str(), url);
                        assert!(req.body().is_none());
                        let header = &req.headers()[reqwest::header::AUTHORIZATION];
                        assert!(header.is_sensitive() && header == &format!("Bearer {KEY}"));
                        Ok((
                            200,
                            br#"{"data":[{"id":"Model-X","owner":"private"}],"extra":"hidden"}"#.to_vec(),
                        ))
                    },
                )
                .unwrap();
            assert_eq!(calls.get(), 1);
            assert_eq!(result, serde_json::json!({"data":[{"id":"Model-X"}]}));
        });
    }
    fixture("http://127.0.0.1:1234", KEY, |s, id| {
        assert!(s.prepare_models(id).is_err())
    });
}

#[test]
fn no_transport_after_denial_expiry_cancel_delete_or_rotation() {
    fixture(BASE, KEY, |s, id| {
        assert!(s.prepare_models("wrong").is_err());
        assert_eq!(
            s.prepare_models(id).unwrap().run(|_| false, WAIT, never),
            Err(CANCELLED)
        );
        let mut old = s.prepare_models(id).unwrap();
        old.expires = Instant::now();
        assert_eq!(old.run(|_| panic!("expired"), WAIT, never), Err(STALE));
        assert_eq!(
            s.prepare_models(id).unwrap().run(
                |_| {
                    s.invalidate().unwrap();
                    true
                },
                WAIT,
                never
            ),
            Err(CANCELLED)
        );
        let replaced = s.prepare_models(id).unwrap();
        s.prepare_models(id).unwrap();
        assert_eq!(replaced.run(|_| panic!("replaced"), WAIT, never), Err(CANCELLED));
        assert_eq!(
            s.prepare_models(id).unwrap().run(
                |_| {
                    s.locked(|store| {
                        save(
                            store,
                            Save {
                                base_url: BASE.into(),
                                model: "Bound".into(),
                                api_key: "synthetic-next".into(),
                                previous_ref: Some(id.into()),
                            },
                            "b".repeat(43),
                        )
                    })
                    .unwrap();
                    true
                },
                WAIT,
                never
            ),
            Err(STALE)
        );
        let next = "b".repeat(43);
        assert_eq!(
            s.prepare_models(&next).unwrap().run(
                |_| {
                    s.locked(|store| {
                        remove(
                            store,
                            KeyRef {
                                key_ref: next.clone(),
                            },
                        )
                    })
                    .unwrap();
                    true
                },
                WAIT,
                never
            ),
            Err(STALE)
        );
    });
}

#[test]
fn wait_releases_both_locks_and_late_rows_are_discarded() {
    for revoke in [true, false] {
        fixture(BASE, KEY, |s, id| {
            let result = s.prepare_models(id).unwrap().run(
                |_| true,
                WAIT,
                |_, _| async {
                    tokio::task::yield_now().await;
                    if revoke {
                        s.locked(|store| remove(store, KeyRef { key_ref: id.into() }))?;
                    } else {
                        s.invalidate()?;
                    }
                    Ok((200, br#"{"data":[{"id":"late"}]}"#.to_vec()))
                },
            );
            assert_eq!(result, Err(if revoke { STALE } else { CANCELLED }));
        });
    }
}

#[test]
fn provider_failures_redirects_and_secret_echoes_are_opaque() {
    fixture(BASE, "z9", |s, id| {
        for reply in [
            Err("synthetic-private-error"),
            Ok((302, b"https://other.invalid".to_vec())),
            Ok((401, b"private".to_vec())),
            Ok((200, vec![b' '; LIMIT + 1])),
            Ok((200, br#"{"data":[["model"]]}"#.to_vec())),
            Ok((200, b"invalid".to_vec())),
            Ok((200, br#"{"data":[],"error":"private"}"#.to_vec())),
            Ok((200, br#"{"data":[{"id":"model-z\u0039"}]}"#.to_vec())),
        ] {
            let result = s
                .prepare_models(id)
                .unwrap()
                .run(|_| true, WAIT, |_, _| ready(reply));
            assert!(matches!(result, Err(FAILED)));
        }
    });
}

#[test]
fn timeout_drops_pending_transport_without_a_second_attempt() {
    fixture(BASE, KEY, |s, id| {
        let calls = Cell::new(0);
        let result = s.prepare_models(id).unwrap().run(
            |_| true,
            Duration::from_millis(5),
            |_, _| {
                calls.set(calls.get() + 1);
                std::future::pending()
            },
        );
        assert_eq!(calls.get(), 1);
        assert!(matches!(result, Err(FAILED)));
    });
}

// Set only by the opt-in loopback test, consumed on this thread by one client.
thread_local! {
    pub(super) static NEXT_CA: std::cell::Cell<Option<reqwest::Certificate>> = const { std::cell::Cell::new(None) };
}
