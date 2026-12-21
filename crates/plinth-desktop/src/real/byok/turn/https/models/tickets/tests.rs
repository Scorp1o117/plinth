use super::super::super::super::super::{remove, save, KeyRef, Save};
use super::super::tests::{fixture, never};
use super::*;
use std::sync::Barrier;
use std::time::Duration;

const BASE: &str = "https://fixture.invalid/custom/";
const URL: &str = "https://fixture.invalid/custom/models";
const KEY: &str = "synthetic-list-ticket";

fn blocked<P>(t: &Tickets<P>, caller: &Window, id: &str)
where
    P: Fn(usize, &[u16], &dyn Fn() -> bool) -> Option<Vec<u16>> + Sync,
{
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
        let present = |hwnd: usize, doc: &[u16], live: &dyn Fn() -> bool| {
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
        let t = Tickets::new(&owner, session, &|_: usize, _: &[u16], _: &dyn Fn() -> bool| -> Option<Vec<u16>> {
            panic!("unexpected prompt")
        });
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
            let present = |_: usize, _: &[u16], _: &dyn Fn() -> bool| receipt.clone();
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
            let present = |_: usize, doc: &[u16], _: &dyn Fn() -> bool| {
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
            let present = |_: usize, doc: &[u16], live: &dyn Fn() -> bool| {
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
            let old = Main::attach(&mut current, "main", "main", 42, || old_session.clone()).unwrap();
            let never_prompt = |_: usize, _: &[u16], _: &dyn Fn() -> bool| -> Option<Vec<u16>> {
                panic!("unexpected prompt")
            };
            let before = Tickets::for_main(&old, &never_prompt);
            before.stage(&old.owner, old_ref, "old".into()).unwrap();
            assert!(Main::attach(&mut current, "aux", "main", 42, || old_session.clone()).is_err());
            assert!(!old.owner.destroyed());
            let new = Main::attach(&mut current, "main", "main", 42, || new_session.clone()).unwrap();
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
            assert!(Main::attach(&mut current, "main", "main", 0, || new_session.clone()).is_err());
            assert!(current.is_none() && new.owner.destroyed());
            assert!(Main::attach(&mut current, "main", "aux", 42, || new_session.clone()).is_err());
        });
    });
}

#[test]
fn lifecycle_destroy_during_confirmation_prevents_handoff() {
    fixture(BASE, KEY, |session, key_ref| {
        let main = Main::attach(&mut None, "main", "main", 42, || session.clone()).unwrap();
        let present = |_: usize, doc: &[u16], live: &dyn Fn() -> bool| {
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
        let main = Main::attach(&mut None, "main", "main", 42, || session.clone()).unwrap();
        let present = |_: usize, doc: &[u16], _: &dyn Fn() -> bool| Some(doc.to_vec());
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

#[test]
fn host_tickets_prepare_scope_exit_consumes_once() {
    fixture(BASE, KEY, |session, key_ref| {
        let present = |hwnd: usize, doc: &[u16], live: &dyn Fn() -> bool| {
            assert_eq!(hwnd, 42);
            assert!(live());
            Some(doc.to_vec())
        };
        let held = {
            let main = Main::attach(&mut None, "main", "main", 42, || session.clone()).unwrap();
            HostTickets::new(main, &present)
        };
        let id = {
            held.stage(key_ref, "held-once".into()).unwrap()
        };
        let reply = held
            .consume_with(&id, |listing, confirm| {
                listing.run(confirm, Duration::from_secs(1), |_, req| {
                    assert_eq!(req.method(), reqwest::Method::GET);
                    assert_eq!(req.url().as_str(), URL);
                    std::future::ready(Ok((200, br#"{"data":[{"id":"Held"}]}"#.to_vec())))
                })
            })
            .unwrap();
        assert_eq!(reply, serde_json::json!({"data":[{"id":"Held"}]}));
        assert!(held.consume_with(&id, |_, _| panic!("second consume must not run")).is_err());
    });
}

#[test]
fn host_tickets_cancel_and_destroy_reject_later_scope() {
    fixture(BASE, KEY, |session, key_ref| {
        let present = |_: usize, doc: &[u16], _: &dyn Fn() -> bool| Some(doc.to_vec());
        let held = HostTickets::new(
            Main::attach(&mut None, "main", "main", 42, || session.clone()).unwrap(),
            &present,
        );
        held.stage(key_ref, "cancel-me".into()).unwrap();
        {
            held.cancel("cancel-me").unwrap();
        }
        assert!(held
            .consume_with("cancel-me", |_, _| panic!("cancelled ticket revived"))
            .is_err());
        held.stage(key_ref, "destroy-me".into()).unwrap();
        let generation = *session.generation.borrow();
        {
            held.destroy();
        }
        // First destroy must invalidate the session exactly once; a repeated
        // destroy callback is idempotent.
        assert_eq!(*session.generation.borrow(), generation + 1);
        held.destroy();
        assert_eq!(*session.generation.borrow(), generation + 1);
        assert!(held
            .consume_with("destroy-me", |_, _| panic!("destroyed ticket revived"))
            .is_err());
        assert!(held.cancel("destroy-me").is_err());
        assert!(held.stage(key_ref, "after-destroy".into()).is_err());
    });
}

#[test]
fn host_tickets_old_generation_destroy_does_not_revoke_new() {
    fixture(BASE, KEY, |old_session, old_ref| {
        fixture(BASE, KEY, |new_session, new_ref| {
            let present = |_: usize, doc: &[u16], live: &dyn Fn() -> bool| {
                assert!(live());
                Some(doc.to_vec())
            };
            let mut current = None;
            let old_main =
                Main::attach(&mut current, "main", "main", 42, || old_session.clone()).unwrap();
            let old = HostTickets::new(old_main.clone(), &present);
            old.stage(old_ref, "old".into()).unwrap();
            let old_generation = *old_session.generation.borrow();
            let new_main =
                Main::attach(&mut current, "main", "main", 42, || new_session.clone()).unwrap();
            // Replacement destroys the old generation and invalidates its
            // session before the new one exists; repeated old callbacks do not
            // invalidate it again and never touch the new session.
            assert_eq!(*old_session.generation.borrow(), old_generation + 1);
            let new = HostTickets::new(new_main.clone(), &present);
            let new_id = {
                new.stage(new_ref, "new".into()).unwrap()
            };
            assert!(old
                .consume_with("old", |_, _| panic!("old ticket used after replacement"))
                .is_err());
            assert!(old.stage(old_ref, "again".into()).is_err());
            let generation = *new_session.generation.borrow();
            old.destroy();
            old_main.destroy();
            assert_eq!(*old_session.generation.borrow(), old_generation + 1);
            assert_eq!(*new_session.generation.borrow(), generation);
            let reply = new
                .consume_with(&new_id, |listing, confirm| {
                    listing.run(confirm, Duration::from_secs(1), |_, _| {
                        std::future::ready(Ok((200, br#"{"data":[{"id":"New"}]}"#.to_vec())))
                    })
                })
                .unwrap();
            assert_eq!(reply, serde_json::json!({"data":[{"id":"New"}]}));
        });
    });
}

// Compile-time contract for a host-held value crossing Tauri managed state or a
// blocking worker boundary. A plain function pointer is a real 'static,
// Send + Sync presenter; no runtime mock is involved.
#[test]
fn ticket_holder_send_sync_contract() {
    type HostPresenter = fn(usize, &[u16], &dyn Fn() -> bool) -> Option<Vec<u16>>;
    fn assert_send_sync<T: Send + Sync + 'static>() {}
    assert_send_sync::<Window>();
    assert_send_sync::<Main>();
    assert_send_sync::<HostTickets<HostPresenter>>();
    assert_send_sync::<Arc<HostTickets<HostPresenter>>>();
    assert_send_sync::<std::sync::Mutex<Option<Arc<HostTickets<HostPresenter>>>>>();
}
