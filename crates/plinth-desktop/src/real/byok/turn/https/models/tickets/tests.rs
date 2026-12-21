use super::super::super::super::super::{remove, save, KeyRef, Save};
use super::super::tests::{fixture, never};
use super::*;
use std::sync::Barrier;
use std::time::Duration;

const BASE: &str = "https://fixture.invalid/custom/";
const URL: &str = "https://fixture.invalid/custom/models";
const KEY: &str = "synthetic-list-ticket";

fn blocked(t: &Tickets, caller: &Window, id: &str) {
    let result = t.consume(caller, id, |listing, confirm| {
        listing.run(confirm, Duration::from_secs(1), never)
    });
    assert!(result.is_err());
}

#[test]
fn only_originating_main_window_can_consume_once() {
    assert!(Window::main("settings", 1).is_err());
    assert!(Window::main("main", 0).is_err());
    fixture(BASE, KEY, |session, key_ref| {
        let owner = Window::main("main", 42).unwrap();
        let present = |hwnd, doc: &[u16], live: &dyn Fn() -> bool| {
            assert_eq!(hwnd, 42);
            assert!(live());
            let text = String::from_utf16(doc).unwrap();
            assert_eq!(
                text.lines().next(),
                Some("GET https://fixture.invalid/custom/models")
            );
            assert!(!text.contains(KEY) && !text.contains(key_ref));
            Some(doc.to_vec())
        };
        let t = Tickets::new(&owner, session, &present);
        let id = t.stage(&owner, key_ref, "one".into()).unwrap();
        for other in [
            Window::main("main", 43).unwrap(),
            Window::main("main", 42).unwrap(),
        ] {
            assert!(t.stage(&other, key_ref, "two".into()).is_err());
            assert!(t.cancel(&other, &id).is_err());
            assert!(t.close(&other).is_err());
            blocked(&t, &other, &id);
        }
        blocked(&t, &owner, "wrong");
        let mut calls = 0;
        let reply = t
            .consume(&owner, &id, |listing, confirm| {
                blocked(&t, &owner, &id);
                listing.run(confirm, Duration::from_secs(1), |_, request| {
                    calls += 1;
                    assert_eq!(request.method(), reqwest::Method::GET);
                    assert_eq!(request.url().as_str(), URL);
                    assert!(request.body().is_none());
                    std::future::ready(Ok((200, br#"{"data":[{"id":"A"}]}"#.to_vec())))
                })
            })
            .unwrap();
        assert_eq!(reply, serde_json::json!({"data":[{"id":"A"}]}));
        blocked(&t, &owner, &id);
        assert_eq!(calls, 1);
    });
}

#[test]
fn expired_cancelled_superseded_and_closed_tickets_never_prompt() {
    fixture(BASE, KEY, |session, key_ref| {
        let owner = Window::main("main", 42).unwrap();
        let t = Tickets::new(&owner, session, &|_, _, _| panic!("unexpected prompt"));
        for id in ["expired", "cleanup"] {
            t.stage(&owner, key_ref, id.into()).unwrap();
            t.state
                .lock()
                .unwrap()
                .slot
                .as_mut()
                .unwrap()
                .pending
                .as_mut()
                .unwrap()
                .expires = Instant::now();
            if id == "cleanup" {
                t.expire(id).unwrap();
            }
            blocked(&t, &owner, id);
        }
        t.stage(&owner, key_ref, "old".into()).unwrap();
        t.stage(&owner, key_ref, "new".into()).unwrap();
        t.expire("old").unwrap();
        assert!(t.cancel(&owner, "old").is_err());
        blocked(&t, &owner, "old");
        t.cancel(&owner, "new").unwrap();
        blocked(&t, &owner, "new");
        t.stage(&owner, key_ref, "last".into()).unwrap();
        t.close(&owner).unwrap();
        blocked(&t, &owner, "last");
        assert!(t.stage(&owner, key_ref, "again".into()).is_err());
    });
}

#[test]
fn denial_or_changed_native_readback_consumes_the_ticket() {
    fixture(BASE, KEY, |session, key_ref| {
        let owner = Window::main("main", 42).unwrap();
        for receipt in [
            None,
            Some(Vec::new()),
            Some("GET https://other.invalid/models".encode_utf16().collect()),
        ] {
            let present = |_, _: &[u16], _: &dyn Fn() -> bool| receipt.clone();
            let t = Tickets::new(&owner, session, &present);
            let id = t.stage(&owner, key_ref, "review".into()).unwrap();
            blocked(&t, &owner, &id);
            blocked(&t, &owner, &id);
        }
    });
}

#[test]
fn deletion_or_rotation_during_the_question_cannot_authorize_a_get() {
    for delete in [true, false] {
        fixture(BASE, KEY, |session, key_ref| {
            let owner = Window::main("main", 42).unwrap();
            let present = |_, doc: &[u16], _: &dyn Fn() -> bool| {
                session
                    .locked(|store| {
                        if delete {
                            remove(
                                store,
                                KeyRef {
                                    key_ref: key_ref.into(),
                                },
                            )
                        } else {
                            save(
                                store,
                                Save {
                                    base_url: BASE.into(),
                                    model: "Bound".into(),
                                    api_key: "synthetic-next".into(),
                                    previous_ref: Some(key_ref.into()),
                                },
                                "b".repeat(43),
                            )
                            .map(|_| ())
                        }
                    })
                    .unwrap();
                Some(doc.to_vec())
            };
            let t = Tickets::new(&owner, session, &present);
            let id = t.stage(&owner, key_ref, "review".into()).unwrap();
            blocked(&t, &owner, &id);
        });
    }
}

#[test]
fn cancellation_or_replacement_during_prompt_rejects_a_late_receipt() {
    for replace in [true, false] {
        fixture(BASE, KEY, |session, key_ref| {
            let owner = Window::main("main", 42).unwrap();
            let rendezvous = Barrier::new(2);
            let present = |_, doc: &[u16], live: &dyn Fn() -> bool| {
                rendezvous.wait();
                rendezvous.wait();
                assert!(!live());
                Some(doc.to_vec())
            };
            let t = Tickets::new(&owner, session, &present);
            t.stage(&owner, key_ref, "old".into()).unwrap();
            std::thread::scope(|scope| {
                scope.spawn(|| blocked(&t, &owner, "old"));
                rendezvous.wait();
                if replace {
                    t.stage(&owner, key_ref, "next".into()).unwrap();
                } else {
                    t.cancel(&owner, "old").unwrap();
                }
                rendezvous.wait();
            });
            if replace {
                t.cancel(&owner, "next").unwrap();
            }
        });
    }
}

#[test]
fn lifecycle_replacing_same_handle_rejects_old_owner_and_late_destroy() {
    fixture(BASE, KEY, |old_session, old_ref| {
        fixture(BASE, KEY, |new_session, new_ref| {
            let mut current = None;
            let old = Main::attach(&mut current, "main", "main", 42, || old_session).unwrap();
            let never_prompt = |_, _: &[u16], _: &dyn Fn() -> bool| panic!("unexpected prompt");
            let before = Tickets::for_main(&old, &never_prompt);
            before.stage(&old.owner, old_ref, "old".into()).unwrap();
            assert!(Main::attach(&mut current, "aux", "main", 42, || old_session).is_err());
            assert!(!old.owner.destroyed());
            let new = Main::attach(&mut current, "main", "main", 42, || new_session).unwrap();
            let after = Tickets::for_main(&new, &never_prompt);
            assert!(old.owner.destroyed());
            blocked(&before, &old.owner, "old");
            blocked(&before, &new.owner, "old");
            assert!(before.stage(&old.owner, old_ref, "again".into()).is_err());
            after.stage(&new.owner, new_ref, "new".into()).unwrap();
            blocked(&after, &old.owner, "new");
            blocked(&after, &new.owner, "old");
            let generation = *new_session.generation.borrow();
            old.destroy();
            assert_eq!(*new_session.generation.borrow(), generation);
            after.cancel(&new.owner, "new").unwrap();
            assert!(Main::attach(&mut current, "main", "main", 0, || new_session).is_err());
            assert!(current.is_none() && new.owner.destroyed());
            assert!(Main::attach(&mut current, "main", "aux", 42, || new_session).is_err());
        });
    });
}

#[test]
fn lifecycle_destroy_during_confirmation_prevents_handoff() {
    fixture(BASE, KEY, |session, key_ref| {
        let main = Main::attach(&mut None, "main", "main", 42, || session).unwrap();
        let present = |_, doc: &[u16], live: &dyn Fn() -> bool| {
            assert!(live());
            main.destroy();
            assert!(!live());
            Some(doc.to_vec())
        };
        let tickets = Tickets::for_main(&main, &present);
        tickets.stage(&main.owner, key_ref, "pending".into()).unwrap();
        let generation = *session.generation.borrow();
        blocked(&tickets, &main.owner, "pending");
        assert_ne!(*session.generation.borrow(), generation);
        assert!(tickets.cancel(&main.owner, "pending").is_err());
    });
}

#[test]
fn lifecycle_destroy_discards_in_flight_result() {
    fixture(BASE, KEY, |session, key_ref| {
        let main = Main::attach(&mut None, "main", "main", 42, || session).unwrap();
        let present = |_, doc: &[u16], _: &dyn Fn() -> bool| Some(doc.to_vec());
        let tickets = Tickets::for_main(&main, &present);
        tickets.stage(&main.owner, key_ref, "sent".into()).unwrap();
        let mut handoffs = 0;
        let result = tickets.consume(&main.owner, "sent", |listing, confirm| {
            listing.run(confirm, Duration::from_secs(1), |_, _| async {
                handoffs += 1;
                // Yield past the first poll so the generation guard is released.
                tokio::task::yield_now().await;
                main.destroy();
                Ok((200, br#"{"data":[{"id":"late"}]}"#.to_vec()))
            })
        });
        assert_eq!(handoffs, 1);
        assert_eq!(result, Err(STALE));
    });
}
