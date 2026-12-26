use super::super::gate::Gate;
use super::super::{remove, save, KeyRef, Save, INVALID};
use super::*;
use plinth_runtime::secrets::MemorySecrets;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Condvar;
use std::net::{TcpListener, TcpStream};

// Compatibility adapter for the original #424 callback fixtures only.
impl Turn<'_> {
    fn send<Wait>(
        self,
        confirm: impl FnOnce(&str, &str, &str) -> bool,
        post_once: impl FnOnce(&str, &str, &[u8]) -> Result<Wait>,
    ) -> Result<String>
    where
        Wait: FnOnce() -> Result<(u16, Vec<u8>)>,
    {
        let decision = || confirm(&self.endpoint, &self.target.model, &self.text);
        drop(self.current()?);
        if Instant::now() >= self.expires {
            return Err(STALE);
        }
        if !decision() {
            return Err(CANCELLED);
        }
        self.send_verified(|doc| Some(doc.units.clone()), post_once)
    }
}

const KEY: &str = "synthetic-turn-530-only";
const TEXT: &str = "  本次文本\nonly  ";

fn fixture(run: impl FnOnce(&Session, Profile, &TcpListener)) {
    let dir = tempfile::tempdir().unwrap();
    let gate = Gate::new(dir.path(), "SyntheticOnly/turn").unwrap();
    let store = MemorySecrets::default();
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let req = Save {
        base_url: format!("http://{}/tenant/v1/", server.local_addr().unwrap()),
        model: "Model-A".into(),
        api_key: KEY.into(),
        previous_ref: None,
    };
    let target = gate.run(|| save(&store, req, "a".repeat(43))).unwrap();
    run(&Session { gate, store, generation: watch::channel(0).0 }, target, &server);
    server.set_nonblocking(true).unwrap();
    assert_eq!(server.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
}

// One fixed test listener only. Never resolve or dial a URL supplied by the caller.
fn post(server: &TcpListener, endpoint: &str, key: &str, body: &[u8]) -> TcpStream {
    let addr = server.local_addr().unwrap();
    assert!(addr.ip().is_loopback());
    assert_eq!(endpoint, format!("http://{addr}/tenant/v1/chat/completions"));
    let mut socket = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).unwrap();
    socket.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    write!(socket, "POST /tenant/v1/chat/completions HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {key}\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n", body.len()).unwrap();
    socket.write_all(body).unwrap();
    socket.shutdown(std::net::Shutdown::Write).unwrap();
    socket
}

fn reply(server: &TcpListener, socket: TcpStream, status: u16, data: &str) -> Result<(u16, Vec<u8>)> {
    let (mut peer, addr) = server.accept().unwrap();
    assert!(addr.ip().is_loopback());
    peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let mut request = String::new();
    peer.read_to_string(&mut request).unwrap();
    let (headers, body) = request.split_once("\r\n\r\n").unwrap();
    assert!(headers.starts_with("POST /tenant/v1/chat/completions HTTP/1.1\r\n"));
    assert!(headers
        .lines()
        .any(|line| line == format!("Authorization: Bearer {KEY}")));
    assert!(!body.contains(KEY));
    assert!(
        serde_json::from_str::<Value>(body).unwrap()
            == json!({
                "model":"Model-A", "stream":false, "messages":[{"role":"user","content":TEXT}]
            })
    );
    let location = format!("http://{}/redirect", server.local_addr().unwrap());
    write!(
        peer,
        "HTTP/1.1 {status} Test\r\nLocation: {location}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{data}",
        data.len()
    )
    .unwrap();
    drop(peer);
    let mut response = String::new();
    socket.take(8192).read_to_string(&mut response).unwrap();
    let (head, body) = response.split_once("\r\n\r\n").unwrap();
    Ok((head.split_whitespace().nth(1).unwrap().parse().unwrap(), body.as_bytes().to_vec()))
}

fn answer(content: &str) -> String {
    json!({"choices":[{"message":{"role":"assistant","content":content}}]}).to_string()
}

fn answer_with_finish(content: &str, finish_reason: Value) -> String {
    json!({"choices":[{"finish_reason":finish_reason,"message":{"role":"assistant","content":content}}]}).to_string()
}

#[test]
fn one_confirmed_post_no_redirect_retry_or_secret_echo() {
    fixture(|s, target, server| {
        for (status, data, expected) in [
            (200, answer("hello"), Ok("hello".to_owned())),
            (200, answer(KEY), Err(FAILED)),
            (200, "invalid".to_owned(), Err(FAILED)),
            (307, answer("redirect"), Err(FAILED)),
            (401, KEY.to_owned(), Err(FAILED)),
        ] {
            let turn = s.prepare(&target, TEXT.into()).unwrap();
            let result = turn.send(
                |endpoint, model, text| {
                    assert_eq!(endpoint, format!("{}chat/completions", target.base_url));
                    assert_eq!((model, text), ("Model-A", TEXT));
                    true
                },
                |url, key, bytes| {
                    assert!(s.gate.try_enter()?.is_none());
                    let socket = post(server, url, key, bytes);
                    Ok(move || {
                        assert!(s.gate.try_enter()?.is_some());
                        reply(server, socket, status, &data)
                    })
                },
            );
            assert!(!format!("{result:?}").contains(KEY));
            assert_eq!(result, expected);
        }
    });
}

fn never(_: &str, _: &str, _: &[u8]) -> Result<fn() -> Result<(u16, Vec<u8>)>> {
    panic!("unexpected send")
}

#[test]
fn refusal_cancellation_expiry_replacement_and_revocation_send_nothing() {
    fixture(|s, mut target, _| {
        let prepare = || s.prepare(&target, TEXT.into()).unwrap();
        assert_eq!(prepare().send(|_, _, _| false, never), Err(CANCELLED));
        let mut expired = prepare();
        expired.expires = Instant::now();
        assert_eq!(expired.send(|_, _, _| panic!("expired"), never), Err(STALE));
        assert_eq!(
            prepare().send(
                |_, _, _| {
                    s.invalidate().unwrap();
                    true
                },
                never
            ),
            Err(CANCELLED)
        );
        let prior = prepare();
        let _next = prepare();
        assert_eq!(prior.send(|_, _, _| true, never), Err(CANCELLED));
        assert_eq!(s.prepare(&target, KEY.into()).err(), Some(INVALID));
        target.model.push('x');
        assert_eq!(s.prepare(&target, TEXT.into()).err(), Some(STALE));
        target.model.pop();
        let original = target.base_url.clone();
        target.base_url.push('x');
        assert_eq!(s.prepare(&target, TEXT.into()).err(), Some(STALE));
        target.base_url = original;
        let turn = s.prepare(&target, TEXT.into()).unwrap();
        let req = Save {
            base_url: target.base_url,
            model: target.model,
            previous_ref: Some(target.key_ref),
            api_key: "synthetic-replacement".into(),
        };
        let replacement = s.gate.run(|| save(&s.store, req, "b".repeat(43))).unwrap();
        assert_eq!(turn.send(|_, _, _| true, never), Err(STALE));
        let turn = s.prepare(&replacement, TEXT.into()).unwrap();
        s.gate
            .run(|| remove(&s.store, KeyRef { key_ref: replacement.key_ref }))
            .unwrap();
        assert_eq!(turn.send(|_, _, _| true, never), Err(STALE));
    });
}

#[test]
fn late_success_and_failure_cannot_replace_a_new_turn() {
    fixture(|s, target, server| {
        for status in [200, 503] {
            let result = s.prepare(&target, TEXT.into()).unwrap().send(
                |_, _, _| true,
                |url, key, body| {
                    let socket = post(server, url, key, body);
                    Ok(|| {
                        let _next = s.prepare(&target, "new".into())?;
                        reply(server, socket, status, &answer("late"))
                    })
                },
            );
            assert_eq!(result, Err(CANCELLED));
        }
    });
}

#[test]
fn revoked_while_waiting_discards_the_reply() {
    fixture(|s, target, server| {
        let result = s.prepare(&target, TEXT.into()).unwrap().send(
            |_, _, _| true,
            |url, key, body| {
                let socket = post(server, url, key, body);
                Ok(|| {
                    s.gate.run(|| remove(&s.store, KeyRef { key_ref: target.key_ref }))?;
                    reply(server, socket, 200, &answer("late"))
                })
            },
        );
        assert_eq!(result, Err(STALE));
    });
}

#[test]
fn bare_origin_confirmation_shows_the_full_destination() {
    fixture(|s, target, server| {
        let origin = format!("http://{}", server.local_addr().unwrap());
        let req = Save {
            base_url: origin.clone(),
            model: target.model,
            api_key: KEY.into(),
            previous_ref: Some(target.key_ref),
        };
        let new = s.gate.run(|| save(&s.store, req, "b".repeat(43))).unwrap();
        let turn = s.prepare(&new, TEXT.into()).unwrap();
        assert_eq!(turn.endpoint, format!("{origin}/v1/chat/completions"));
        assert_eq!(turn.send(|_, _, _| false, never), Err(CANCELLED));
    });
}

// Keep diagnostic-only substitutions out of normal model replies. A child
// isolates the synthetic user name from parallel tests and cached path rules.
#[test]
fn ordinary_answers_survive_diagnostic_redaction() {
    const USER: &str = "SyntheticAccount530";
    if std::env::var("PLINTH_530_ANSWER_CHILD").as_deref() != Ok("1") {
        let module = module_path!().split_once("::").unwrap().1;
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                &format!("{module}::ordinary_answers_survive_diagnostic_redaction"),
            ])
            .env("PLINTH_530_ANSWER_CHILD", "1")
            .env("USERNAME", USER)
            .env("USER", USER)
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    fixture(|s, target, _| {
        let visible = ["help@example.invalid", r"C:\Users\Example\notes.txt", USER].map(|text| {
            assert!(diag::redact(text) != text);
            let result = s
                .prepare(&target, TEXT.into())
                .unwrap()
                .send(|_, _, _| true, |_, _, _| Ok(|| Ok((200, answer(text).into_bytes()))));
            result.as_deref() == Ok(text)
        });
        assert_eq!(visible, [true; 3], "email, path, username");
    });
}

#[test]
fn registered_and_short_active_secrets_never_reach_answers_or_errors() {
    fixture(|s, target, _| {
        const SHORT: &str = "q!7";
        let pending = s.prepare(&target, TEXT.into()).unwrap();
        let mut replacement = None;
        let late = pending.send(
            |_, _, _| true,
            |_, _, _| {
                Ok(|| {
                    let req = Save {
                        base_url: target.base_url,
                        model: target.model,
                        api_key: SHORT.into(),
                        previous_ref: Some(target.key_ref),
                    };
                    replacement = Some(s.locked(|store| save(store, req, "b".repeat(43)))?);
                    Ok((200, answer(KEY).into_bytes()))
                })
            },
        );
        assert!(matches!(late, Err(STALE)));

        let current = replacement.unwrap();
        assert!(diag::is_tracked(KEY));
        assert!(!diag::is_tracked(SHORT));
        assert!(!diag::redact(KEY).contains(KEY));
        for secret in [KEY, SHORT] {
            let mixed = format!("help@example.invalid {secret} end");
            for response in [
                Ok((200, answer(&mixed).into_bytes())),
                Ok((401, mixed.as_bytes().to_vec())),
                Ok((200, mixed.as_bytes().to_vec())),
                Err(secret),
            ] {
                let result = s
                    .prepare(&current, TEXT.into())
                    .unwrap()
                    .send(|_, _, _| true, |_, _, _| Ok(|| response));
                assert!(matches!(result, Err(FAILED)));
            }
        }
        let late = s.prepare(&current, TEXT.into()).unwrap().send(
            |_, _, _| true,
            |_, _, _| {
                Ok(|| {
                    s.locked(|store| remove(store, KeyRef { key_ref: current.key_ref }))?;
                    Ok((200, answer(SHORT).into_bytes()))
                })
            },
        );
        assert!(matches!(late, Err(STALE)));
    });
}

#[test]
fn desktop_ticket_binds_one_native_question_and_reports_handoff() {
    use super::super::{Draft, Ticket};
    assert!(serde_json::from_value::<Draft>(json!({
        "keyRef": "x", "text": TEXT, "baseUrl": "https://other.invalid"
    })).is_err());
    assert!(serde_json::from_value::<Ticket>(json!({"id":"x", "confirmed":true})).is_err());
    fixture(|session, target, _| {
        let bridge = Bridge { session, slot: Mutex::default() };
        let draft = |key_ref: String| Draft { key_ref, text: TEXT.into() };
        assert_eq!(bridge.stage(draft(target.key_ref.clone()), "http".into()), Err(FAILED));
        let req = Save {
            base_url: "https://example.invalid/team/v1".into(),
            model: target.model,
            api_key: KEY.into(),
            previous_ref: Some(target.key_ref),
        };
        let profile = session.locked(|store| save(store, req, "b".repeat(43))).unwrap();
        let stage = |id: &str| bridge.stage(draft(profile.key_ref.clone()), id.into()).unwrap();
        let abandoned = stage("abandoned");
        bridge.expire(&abandoned);
        assert!(bridge.take(&abandoned).is_err());
        let first = stage("first");
        bridge.expire(&abandoned);
        let turn = bridge.take(&first).unwrap();
        assert!(bridge.take(&first).is_err());
        assert_eq!(turn.send(|url, model, text| {
            assert_eq!((url, model, text), ("https://example.invalid/team/v1/chat/completions", "Model-A", TEXT));
            assert!(!bridge.cancel(&first).unwrap());
            true
        }, never), Err(CANCELLED));
        let next = stage("next");
        assert!(bridge.cancel(&first).unwrap());
        let turn = bridge.take(&next).unwrap();
        assert_eq!(turn.send(|_, _, _| true, |_, _, _| Ok(|| {
            assert!(bridge.cancel(&next).unwrap());
            Ok((200, answer("late").into_bytes()))
        })), Err(CANCELLED));
        let last = stage("last");
        let turn = bridge.take(&last).unwrap();
        session.locked(|store| remove(store, KeyRef { key_ref: profile.key_ref.clone() })).unwrap();
        assert_eq!(turn.send(|_, _, _| true, never), Err(STALE));
    });
}

#[test]
fn clipped_prompt_must_not_authorize_hidden_tail() {
    use super::super::Draft;
    fixture(|session, target, _| {
        let profile = session.locked(|store| save(store, Save {
            base_url: "https://synthetic.invalid/v1".into(), model: target.model,
            api_key: KEY.into(), previous_ref: Some(target.key_ref),
        }, "b".repeat(43))).unwrap();
        let bridge = Bridge { session, slot: Mutex::default() };
        let text = "演示😼\n".repeat(16000) + "SYNTHETIC-HIDDEN-END";
        let prepare = |id: &str| {
            let id = bridge.stage(Draft {
                key_ref: profile.key_ref.clone(),
                text: text.clone(),
            }, id.into()).unwrap();
            let turn = bridge.take(&id).unwrap();
            assert!(bridge.take(&id).is_err());
            turn
        };
        // Keep the original fault injection size independent of the current layout.
        let url = "https://synthetic.invalid/v1/chat/completions";
        let model = "Model-A";
        let old = format!("POST {url}\n模型 / Model: {model:?}\n单条文本 / Only this text: {text:?}\n\n交接后无法撤回。Once handed off, this cannot be recalled.");
        let legacy = confirmation::Document { units: old.encode_utf16().collect() };
        assert_eq!(legacy.units.len(), 96169);
        assert!(!legacy.matches(&legacy.units[..4096]));
        assert!(legacy.matches(&legacy.units));
        assert_eq!(prepare("clip").send_verified(|doc| {
            assert!(doc.units.len() > 4096);
            Some(doc.units[..4096].to_vec())
        }, never), Err(CANCELLED));
        assert_eq!(prepare("tail").send_verified(|doc| {
            let mut data = doc.units.clone();
            let pos = data.iter().rposition(|&u| u == b'H' as u16).unwrap();
            data[pos] = b'X' as u16;
            Some(data)
        }, never), Err(CANCELLED));
        assert_eq!(prepare("refuse").send_verified(|_| None, never), Err(CANCELLED));
        assert_eq!(prepare("cancel").send_verified(|doc| {
            assert!(!bridge.cancel("cancel").unwrap());
            Some(doc.units.clone())
        }, never), Err(CANCELLED));
        let mut expired = prepare("expiry");
        expired.expires = Instant::now();
        assert_eq!(expired.send_verified(|_| panic!("expired"), never), Err(STALE));
        let result = prepare("full").send_verified(|doc| {
            let visible = String::from_utf16(&doc.units).unwrap();
            assert!(visible.starts_with(&format!("POST {url}\r\n")));
            assert!(visible.contains(model) && visible.contains("SYNTHETIC-HIDDEN-END"));
            Some(doc.units.clone())
        }, |endpoint, _, bytes| {
            assert_eq!(endpoint, url);
            let body: Value = serde_json::from_slice(bytes).unwrap();
            assert_eq!(body["messages"], json!([{"role":"user","content":text}]));
            Ok(|| Ok((200, answer("ok").into_bytes())))
        });
        assert_eq!(result, Ok("ok".into()));
        assert_eq!(prepare("late").send_verified(|doc| Some(doc.units.clone()), |_, _, _| Ok(|| {
            assert!(bridge.cancel("late").unwrap());
            Ok((200, answer("late").into_bytes()))
        })), Err(CANCELLED));
        assert_eq!(prepare("revoked").send_verified(|doc| {
            session.locked(|store| remove(store, KeyRef { key_ref: profile.key_ref.clone() })).unwrap();
            Some(doc.units.clone())
        }, never), Err(STALE));
    });
}

#[test]
fn confirmation_keeps_line_endings_and_unicode_distinct() {
    let display = |text: &str| confirmation::Document::new("https://synthetic.invalid", "模型", text);
    assert!(display("before\0after").is_none());
    let inputs = ["\n", "\r\n", "\r", "\\n", "\\r\n", "e\u{301}", "é", "🙃\n尾", "尾\u{202e}"];
    for (i, text) in inputs.iter().enumerate() {
        let doc = display(text).unwrap();
        assert!(!doc.units.contains(&0));
        let rendered = String::from_utf16(&doc.units).unwrap();
        assert!(!rendered.replace("\r\n", "").contains(['\n','\r','\u{202e}']));
        for other in &inputs[..i] {
            assert!(!doc.matches(&display(other).unwrap().units));
        }
    }
}

// Supply the complete expected UTF-16 control
// readback independently of Document::new and inspect the real serialized bytes
// at the transport boundary, without opening an HTTPS connection.
#[test]
fn confirmed_snapshot_matches_the_only_wire_message() {
    use super::super::Draft;

    fixture(|session, initial, _| {
        let bridge = Bridge {
            session,
            slot: Mutex::default(),
        };
        let url = "https://synthetic.invalid/team/%E7%94%B2/v1/chat/completions";
        let model = "模型/甲-\"A\"";
        let long = "多字节😼".repeat(12000);
        let text = format!("  首行\r\n\n制表\t与字面\\n、\"引号\"\r末段\n{long}尾甲  \n");
        // CR is quoted, LF becomes a control line break. Neither transformation
        // belongs in the outgoing JSON string.
        let receipt: Vec<u16> = format!(
            "POST {url}\r\n模型 / Model: \"模型/甲-\\\"A\\\"\"\r\n单条文本 / Only this text:\r\n\
             {}首行\\r\r\n\r\n制表\\t与字面\\\\n、\\\"引号\\\"\\r末段\r\n{long}尾甲  \r\n\r\n--- 全文结束 / END ---",
            "  "
        )
        .encode_utf16()
        .collect();
        let replace = |previous_ref: String, id: char, base: &str, name: &str| {
            let req = Save {
                base_url: base.into(),
                model: name.into(),
                api_key: KEY.into(),
                previous_ref: Some(previous_ref),
            };
            session
                .locked(|store| save(store, req, id.to_string().repeat(43)))
                .unwrap()
        };
        let prepare = |profile: &Profile, ticket: &str, content: &str| {
            let draft = Draft {
                key_ref: profile.key_ref.clone(),
                text: content.into(),
            };
            let id = bridge.stage(draft, ticket.into()).unwrap();
            bridge.take(&id).unwrap()
        };
        let base = "https://SYNTHETIC.invalid:443/team/甲/v1/";
        let profile = replace(initial.key_ref, 'b', base, model);
        let approve = |doc: &confirmation::Document| {
            assert!(
                doc.units == receipt,
                "unexpected destination, model or message in the control"
            );
            Some(receipt.clone())
        };
        let check_post = |endpoint: &str, key: &str, bytes: &[u8]| {
            assert_eq!(endpoint, url);
            assert!(key == KEY);
            let body: Value = serde_json::from_slice(bytes).unwrap();
            assert!(
                body == json!({
                    "model": model, "stream": false,
                    "messages": [{"role": "user", "content": text}]
                }),
                "confirmed message and serialized body differ"
            );
        };
        let sent = prepare(&profile, "send", &text).send_verified(approve, |endpoint, key, bytes| {
            check_post(endpoint, key, bytes);
            Ok(|| Ok((200, answer("ok").into_bytes())))
        });
        assert_eq!(sent, Ok("ok".into()));
        assert!(bridge.take("send").is_err());

        // An otherwise identical receipt cannot authorize even one changed field.
        let replay = |_: &confirmation::Document| Some(receipt.clone());
        let changed = prepare(&profile, "tail", &text.replace("尾甲", "尾乙"));
        assert_eq!(changed.send_verified(replay, never), Err(CANCELLED));
        let other = replace(profile.key_ref, 'c', base, "模型/乙-\"A\"");
        assert_eq!(
            prepare(&other, "model", &text).send_verified(replay, never),
            Err(CANCELLED)
        );
        let other = replace(other.key_ref, 'd', "https://synthetic.invalid/team/乙/v1/", model);
        assert_eq!(
            prepare(&other, "url", &text).send_verified(replay, never),
            Err(CANCELLED)
        );

        let current = replace(other.key_ref, 'e', base, model);
        let cancelled = prepare(&current, "cancel", &text).send_verified(
            |doc| {
                let readback = approve(doc);
                assert!(!bridge.cancel("cancel").unwrap());
                readback
            },
            never,
        );
        assert_eq!(cancelled, Err(CANCELLED));
        // Even a rebind with identical public fields retires the old response.
        let mut rebound = None;
        let late = prepare(&current, "late", &text).send_verified(approve, |endpoint, key, bytes| {
            check_post(endpoint, key, bytes);
            Ok(|| {
                rebound = Some(replace(current.key_ref, 'f', base, model));
                Ok((200, answer("must not surface").into_bytes()))
            })
        });
        assert_eq!(late, Err(STALE));
        let active = rebound.unwrap();
        let revoked = prepare(&active, "revoke", &text).send_verified(
            |doc| {
                let readback = approve(doc);
                session
                    .locked(|store| {
                        remove(
                            store,
                            KeyRef {
                                key_ref: active.key_ref,
                            },
                        )
                    })
                    .unwrap();
                readback
            },
            never,
        );
        assert_eq!(revoked, Err(STALE));
    });
}

fn lifecycle_session() -> (tempfile::TempDir, Arc<Session>, Profile) {
    let dir = tempfile::tempdir().unwrap();
    let gate = Gate::new(dir.path(), "SyntheticOnly/turn-lifecycle").unwrap();
    let store = MemorySecrets::default();
    let req = Save {
        base_url: "https://synthetic.invalid/v1".into(),
        model: "Model-A".into(),
        api_key: KEY.into(),
        previous_ref: None,
    };
    let profile = gate.run(|| save(&store, req, "a".repeat(43))).unwrap();
    let session = Arc::new(Session {
        gate,
        store,
        generation: watch::channel(0).0,
    });
    (dir, session, profile)
}

fn turn_draft(profile: &Profile) -> super::super::Draft {
    super::super::Draft { key_ref: profile.key_ref.clone(), text: TEXT.into() }
}

fn approve_units(_: usize, doc: &[u16], live: Live) -> Option<Vec<u16>> {
    assert!(live());
    Some(doc.to_vec())
}

fn approve_listing(_: usize, doc: &[u16], live: &dyn Fn() -> bool) -> Option<Vec<u16>> {
    assert!(live());
    Some(doc.to_vec())
}

#[test]
fn host_turns_require_verified_owner_token() {
    type HostPresenter = fn(usize, &[u16], Live) -> Option<Vec<u16>>;
    fn assert_send_sync<T: Send + Sync + 'static>() {}
    assert_send_sync::<HostTurns<HostPresenter>>();
    assert_send_sync::<Arc<HostTurns<HostPresenter>>>();

    let (_dir, session, profile) = lifecycle_session();
    let main = Main::attach(&mut None, "main", "main", 42, || session.clone()).unwrap();
    let host = HostTurns::new(main.clone(), approve_units);
    let forged = Window::main("main", 42).unwrap();
    assert!(!main.owner.same(&forged));
    assert!(host.stage(&forged, turn_draft(&profile), "forged-stage".into()).is_err());
    assert!(host.review_with(&forged, "any", never).is_err());
    assert!(host.cancel(&forged, "any").is_err());
    assert!(host.close(&forged).is_err());
    assert_eq!(*session.generation.borrow(), 0);
    host.stage(&main.owner, turn_draft(&profile), "owner-only".into()).unwrap();
    assert_eq!(
        host.review_with(&main.owner, "owner-only", |_, _, _| Ok(|| Ok((200, answer("ok").into_bytes())))),
        Ok("ok".into())
    );
    assert_unauthorized_stage_does_not_change_existing_turn();
}

#[test]
fn host_turns_same_label_replacement_revokes_old_ticket() {
    let (_old_dir, old_session, old_profile) = lifecycle_session();
    let (_new_dir, new_session, new_profile) = lifecycle_session();
    let mut current = None;
    let old_main = Main::attach(&mut current, "main", "main", 42, || old_session.clone()).unwrap();
    let old_host = HostTurns::new(old_main.clone(), approve_units);
    old_host.stage(&old_main.owner, turn_draft(&old_profile), "old".into()).unwrap();
    let old_generation = *old_session.generation.borrow();
    let new_generation = *new_session.generation.borrow();

    let new_main = Main::attach(&mut current, "main", "main", 42, || new_session.clone()).unwrap();
    assert!(old_main.owner.destroyed());
    assert!(!new_main.owner.destroyed());
    assert_eq!(*old_session.generation.borrow(), old_generation + 1);
    assert_eq!(*new_session.generation.borrow(), new_generation);
    let new_host = HostTurns::new(new_main.clone(), approve_units);

    assert!(old_host.review_with(&old_main.owner, "old", never).is_err());
    assert!(old_host.cancel(&old_main.owner, "old").is_err());
    assert!(old_host.stage(&old_main.owner, turn_draft(&old_profile), "again".into()).is_err());
    assert!(new_host.review_with(&new_main.owner, "old", never).is_err());
    assert!(new_host.cancel(&new_main.owner, "old").is_err());
    assert!(new_host.stage(&old_main.owner, turn_draft(&new_profile), "cross".into()).is_err());
    assert!(old_host.stage(&new_main.owner, turn_draft(&old_profile), "cross".into()).is_err());
    new_host.stage(&new_main.owner, turn_draft(&new_profile), "new".into()).unwrap();
    assert!(old_host.review_with(&old_main.owner, "new", never).is_err());

    let generation = *new_session.generation.borrow();
    old_host.destroy();
    old_main.destroy();
    assert_eq!(*new_session.generation.borrow(), generation);
    assert_eq!(
        new_host.review_with(&new_main.owner, "new", |_, _, _| Ok(|| Ok((200, answer("new-ok").into_bytes())))),
        Ok("new-ok".into())
    );
    let generation = *new_session.generation.borrow();
    new_main.destroy();
    assert_eq!(*new_session.generation.borrow(), generation + 1);
    new_main.destroy();
    assert_eq!(*new_session.generation.borrow(), generation + 1);
}

#[test]
fn host_turns_tray_hide_cancel_close_and_destroy() {
    let (_dir, session, profile) = lifecycle_session();
    let main = Main::attach(&mut None, "main", "main", 42, || session.clone()).unwrap();
    let host = HostTurns::new(main.clone(), approve_units);
    let owner = main.owner.clone();

    // Hiding to the tray does not destroy the WebView: no lifecycle destroy happens and the ticket stays usable.
    host.stage(&owner, turn_draft(&profile), "tray".into()).unwrap();
    let generation = *session.generation.borrow();
    assert!(!owner.destroyed());
    assert_eq!(
        host.review_with(&owner, "tray", |_, _, _| Ok(|| Ok((200, answer("tray-ok").into_bytes())))),
        Ok("tray-ok".into())
    );
    assert_eq!(*session.generation.borrow(), generation);

    host.stage(&owner, turn_draft(&profile), "cancel".into()).unwrap();
    let generation = *session.generation.borrow();
    assert!(!host.cancel(&owner, "cancel").unwrap());
    assert_eq!(*session.generation.borrow(), generation + 1);
    assert!(host.review_with(&owner, "cancel", never).is_err());
    assert!(host.cancel(&owner, "cancel").is_err());

    host.stage(&owner, turn_draft(&profile), "close".into()).unwrap();
    let generation = *session.generation.borrow();
    host.close(&owner).unwrap();
    assert_eq!(*session.generation.borrow(), generation + 1);
    assert!(!owner.destroyed());
    assert!(host.stage(&owner, turn_draft(&profile), "after-close".into()).is_err());
    assert!(host.review_with(&owner, "close", never).is_err());
    assert!(host.cancel(&owner, "close").is_err());
    assert!(host.close(&owner).is_err());

    let (_dir2, session2, profile2) = lifecycle_session();
    let main2 = Main::attach(&mut None, "main", "main", 42, || session2.clone()).unwrap();
    let host2 = HostTurns::new(main2.clone(), approve_units);
    host2.stage(&main2.owner, turn_draft(&profile2), "destroyed".into()).unwrap();
    let generation = *session2.generation.borrow();
    main2.destroy();
    assert!(main2.owner.destroyed());
    assert_eq!(*session2.generation.borrow(), generation + 1);
    assert!(host2.review_with(&main2.owner, "destroyed", never).is_err());
    assert!(host2.stage(&main2.owner, turn_draft(&profile2), "again".into()).is_err());
    assert!(host2.cancel(&main2.owner, "destroyed").is_err());
}

#[test]
fn host_turns_invalidation_during_confirmation_and_late_reply_discarded() {
    let (_dir, session, profile) = lifecycle_session();
    let main = Main::attach(&mut None, "main", "main", 42, || session.clone()).unwrap();
    let owner = main.owner.clone();
    let presenter_main = main.clone();
    let host = HostTurns::new(main.clone(), move |_: usize, doc: &[u16], live: Live| {
        assert!(live());
        presenter_main.destroy();
        assert!(!live());
        Some(doc.to_vec())
    });
    host.stage(&owner, turn_draft(&profile), "confirm".into()).unwrap();
    let generation = *session.generation.borrow();
    assert_eq!(host.review_with(&owner, "confirm", never), Err(CANCELLED));
    assert_eq!(*session.generation.borrow(), generation + 1);
    assert!(host.cancel(&owner, "confirm").is_err());

    let (_dir2, session2, profile2) = lifecycle_session();
    let main2 = Main::attach(&mut None, "main", "main", 42, || session2.clone()).unwrap();
    let host2 = HostTurns::new(main2.clone(), approve_units);
    host2.stage(&main2.owner, turn_draft(&profile2), "late".into()).unwrap();
    let waiter_main = main2.clone();
    let result = host2.review_with(&main2.owner, "late", move |_, _, _| {
        Ok(move || {
            waiter_main.destroy();
            Ok((200, answer("late-reply").into_bytes()))
        })
    });
    assert_eq!(result, Err("byok_after_handoff"));
    assert!(main2.owner.destroyed());

    let (_dir3, session3, profile3) = lifecycle_session();
    let main3 = Main::attach(&mut None, "main", "main", 42, || session3.clone()).unwrap();
    let host3 = Arc::new(HostTurns::new(main3.clone(), approve_units));
    host3.stage(&main3.owner, turn_draft(&profile3), "cancel-late".into()).unwrap();
    let owner3 = main3.owner.clone();
    let cancel_host = host3.clone();
    let result = host3.review_with(&main3.owner, "cancel-late", move |_, _, _| {
        Ok(move || {
            assert!(cancel_host.cancel(&owner3, "cancel-late").unwrap());
            Ok((200, answer("late-cancel").into_bytes()))
        })
    });
    assert_eq!(result, Err("byok_after_handoff"));
    assert_failed_replacement_blocks_old_confirmation();
    assert_rejected_replacement_text_revokes_old_confirmation("nul\0text".into());
    assert_rejected_replacement_text_revokes_old_confirmation(format!("known {KEY}"));
}

#[test]
fn completed_review_releases_slot_old_cancel_is_stale_and_next_turn_still_works() {
    let (_dir, session, profile) = lifecycle_session();
    let main = Main::attach(&mut None, "main", "main", 42, || session.clone()).unwrap();
    let host = HostTurns::new(main.clone(), approve_units);
    let owner = main.owner.clone();

    host.stage(&owner, turn_draft(&profile), "completed".into()).unwrap();
    assert_eq!(
        host.review_with(&owner, "completed", |_, _, _| Ok(|| Ok((200, answer("completed-ok").into_bytes())))),
        Ok("completed-ok".into())
    );

    // A successful review clears the matching slot in finish; cancelling the
    // completed ticket must report stale rather than handed-off/not-sent.
    let generation = *session.generation.borrow();
    assert_eq!(host.review_with(&owner, "completed", never), Err(STALE));
    assert_eq!(host.cancel(&owner, "completed"), Err(STALE));
    assert_eq!(*session.generation.borrow(), generation);

    // The stale cancel must not disturb a later ticket on the same host.
    host.stage(&owner, turn_draft(&profile), "next".into()).unwrap();
    assert_eq!(
        host.review_with(&owner, "next", |_, _, _| Ok(|| Ok((200, answer("next-ok").into_bytes())))),
        Ok("next-ok".into())
    );

    // Blank or whitespace-only 200 JSON with finish_reason length is rejected
    // by the production response parser after handoff; HostTurns::finish must
    // expose the exact post-handoff uncertain code, not byok_request_failed.
    for (ticket, raw) in [
        ("blank-length", answer_with_finish("", json!("length"))),
        ("whitespace-length", answer_with_finish(" \t\r\n", json!("length"))),
    ] {
        host.stage(&owner, turn_draft(&profile), ticket.into()).unwrap();
        let result = host.review_with(&owner, ticket, move |_, _, _| {
            Ok(move || Ok((200, raw.into_bytes())))
        });
        assert_eq!(result, Err("byok_after_handoff"));
        assert_eq!(host.review_with(&owner, ticket, never), Err(STALE));
        assert_eq!(host.cancel(&owner, ticket), Err(STALE));
    }
}

#[test]
fn host_turns_and_listing_tickets_are_isolated() {
    let (_listing_dir, listing_session, listing_profile) = lifecycle_session();
    let (_turn_dir, turn_session, turn_profile) = lifecycle_session();
    let mut listing_current = None;
    let listing_main = Main::attach(&mut listing_current, "main", "main", 42, || listing_session.clone()).unwrap();
    let mut turn_current = None;
    let turn_main = Main::attach(&mut turn_current, "main", "main", 42, || turn_session.clone()).unwrap();
    assert!(!listing_main.owner.same(&turn_main.owner));
    let listing = super::https::models::tickets::HostTickets::new(listing_main.clone(), approve_listing);
    let turn = HostTurns::new(turn_main.clone(), approve_units);

    listing.stage(&listing_profile.key_ref, "list-ticket".into()).unwrap();
    turn.stage(&turn_main.owner, turn_draft(&turn_profile), "turn-ticket".into()).unwrap();
    let listing_generation = *listing_session.generation.borrow();
    let turn_generation = *turn_session.generation.borrow();

    assert!(turn.review_with(&turn_main.owner, "list-ticket", never).is_err());
    assert!(listing.cancel("turn-ticket").is_err());
    assert!(!turn.cancel(&turn_main.owner, "turn-ticket").unwrap());
    assert_eq!(*turn_session.generation.borrow(), turn_generation + 1);
    assert_eq!(*listing_session.generation.borrow(), listing_generation);

    listing.cancel("list-ticket").unwrap();
    assert_eq!(*listing_session.generation.borrow(), listing_generation + 1);
    assert_eq!(*turn_session.generation.borrow(), turn_generation + 1);

    listing.stage(&listing_profile.key_ref, "list-2".into()).unwrap();
    turn.stage(&turn_main.owner, turn_draft(&turn_profile), "turn-2".into()).unwrap();
    let listing_before = *listing_session.generation.borrow();
    let turn_before = *turn_session.generation.borrow();
    assert_eq!(
        turn.review_with(&turn_main.owner, "turn-2", |_, _, _| Ok(|| Ok((200, answer("turn-only").into_bytes())))),
        Ok("turn-only".into())
    );
    assert_eq!(*listing_session.generation.borrow(), listing_before);
    assert_eq!(*turn_session.generation.borrow(), turn_before);
    listing.cancel("list-2").unwrap();

    listing.stage(&listing_profile.key_ref, "list-3".into()).unwrap();
    turn.stage(&turn_main.owner, turn_draft(&turn_profile), "turn-3".into()).unwrap();
    let listing_before = *listing_session.generation.borrow();
    let turn_before = *turn_session.generation.borrow();
    turn_main.destroy();
    assert_eq!(*turn_session.generation.borrow(), turn_before + 1);
    assert_eq!(*listing_session.generation.borrow(), listing_before);
    listing.cancel("list-3").unwrap();
    assert_eq!(*listing_session.generation.borrow(), listing_before + 1);
    assert!(turn.review_with(&turn_main.owner, "turn-3", never).is_err());
    assert_failed_replacement_keeps_listing_isolated();
}

const SUMMARY: &str = "  本地摘要：仅这一段。\n第二行稍长  ";
const HISTORY: &str = "HISTORY-MUST-NOT-APPEAR";
const DRAFT: &str = "UNSENT-DRAFT-MUST-NOT-APPEAR";

fn summary_draft(profile: &Profile, text: &str) -> super::super::Draft {
    super::super::Draft { key_ref: profile.key_ref.clone(), text: text.into() }
}

#[test]
fn host_turns_native_presenter_binds_one_selected_summary_and_owner() {
    let (_dir, session, profile) = lifecycle_session();
    let main = Main::attach(&mut None, "main", "main", 42, || session.clone()).unwrap();
    let owner = main.owner.clone();
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let p_calls = calls.clone();
    let p_seen = seen.clone();
    let presenter = move |owner: usize, units: &[u16], live: Live| {
        p_calls.fetch_add(1, Ordering::SeqCst);
        let p_seen = p_seen.clone();
        presenter::confirm_with(owner, units, live, move |owner, doc, live| {
            assert_eq!(owner, 42);
            assert!(live());
            let rendered = String::from_utf16(&doc.units).unwrap();
            assert!(!rendered.contains(KEY));
            *p_seen.lock().unwrap() = vec![rendered];
            Some(doc.units.clone())
        })
    };
    let host = HostTurns::new(main.clone(), presenter);
    let _native_typed: HostTurns<fn(usize, &[u16], Live) -> Option<Vec<u16>>> = HostTurns::new_native(main.clone());
    let never_show = |_: usize, _: &confirmation::Document, _: Live| -> Option<Vec<u16>> { panic!("dialog opened") };
    assert!(presenter::confirm_with(42, &[b'x' as u16], Arc::new(|| false), never_show).is_none());
    assert!(presenter::confirm_with(0, &[b'x' as u16], Arc::new(|| true), never_show).is_none());
    assert!(presenter::confirm_with(42, &[], Arc::new(|| true), never_show).is_none());
    assert!(presenter::confirm_with(42, &[0], Arc::new(|| true), never_show).is_none());
    assert!(presenter::native(0, &[b'x' as u16], Arc::new(|| false)).is_none());
    assert!(presenter::native(42, &[b'x' as u16], Arc::new(|| false)).is_none());

    let forged = Window::main("main", 42).unwrap();
    host.stage(&owner, summary_draft(&profile, SUMMARY), "summary".into()).unwrap();
    let before = *session.generation.borrow();
    assert!(host.review_with(&forged, "summary", never).is_err());
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(*session.generation.borrow(), before);

    let posts = Arc::new(AtomicUsize::new(0));
    let bodies = Arc::new(Mutex::new(Vec::<Vec<u8>>::new()));
    let post_calls = posts.clone();
    let post_bodies = bodies.clone();
    let result = host.review_with(&owner, "summary", move |endpoint, key, body| {
        assert_eq!(endpoint, "https://synthetic.invalid/v1/chat/completions");
        assert_eq!(key, KEY);
        post_calls.fetch_add(1, Ordering::SeqCst);
        post_bodies.lock().unwrap().push(body.to_vec());
        Ok(|| Ok((200, answer("synthetic-ok").into_bytes())))
    });
    assert_eq!(result, Ok("synthetic-ok".into()));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(posts.load(Ordering::SeqCst), 1);

    let docs = seen.lock().unwrap();
    assert_eq!(docs.len(), 1);
    let expected = "POST https://synthetic.invalid/v1/chat/completions\r\n模型 / Model: \"Model-A\"\r\n单条文本 / Only this text:\r\n  本地摘要：仅这一段。\r\n第二行稍长  \r\n--- 全文结束 / END ---";
    assert_eq!(docs[0], expected);
    assert!(!docs[0].contains(HISTORY) && !docs[0].contains(DRAFT) && !docs[0].contains(KEY));
    drop(docs);
    let body: Value = serde_json::from_slice(&bodies.lock().unwrap()[0]).unwrap();
    assert_eq!(body, json!({
        "model": "Model-A", "stream": false,
        "messages": [{"role": "user", "content": SUMMARY}]
    }));
    assert_eq!(host.review_with(&owner, "summary", never), Err(STALE));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(posts.load(Ordering::SeqCst), 1);
}

#[test]
fn host_turns_native_presenter_rejects_cancel_tamper_and_window_loss() {
    let (_dir, session, profile) = lifecycle_session();
    let main = Main::attach(&mut None, "main", "main", 42, || session.clone()).unwrap();
    let owner = main.owner.clone();
    let mode = Arc::new(AtomicUsize::new(0));
    let calls = Arc::new(AtomicUsize::new(0));
    let destroy_main = main.clone();
    let m = mode.clone();
    let c = calls.clone();
    let host = HostTurns::new(main.clone(), move |owner: usize, units: &[u16], live: Live| {
        c.fetch_add(1, Ordering::SeqCst);
        let mode = m.load(Ordering::SeqCst);
        let destroy_main = destroy_main.clone();
        presenter::confirm_with(owner, units, live, move |_owner, doc, live| match mode {
            0 => None,
            1 => {
                let mut tampered = doc.units.clone();
                tampered[0] = b'X' as u16;
                Some(tampered)
            }
            2 => {
                destroy_main.destroy();
                assert!(!live());
                Some(doc.units.clone())
            }
            _ => panic!("unexpected mode"),
        })
    });

    host.stage(&owner, summary_draft(&profile, SUMMARY), "cancel".into()).unwrap();
    mode.store(0, Ordering::SeqCst);
    assert_eq!(host.review_with(&owner, "cancel", never), Err(CANCELLED));
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    host.stage(&owner, summary_draft(&profile, SUMMARY), "tamper".into()).unwrap();
    mode.store(1, Ordering::SeqCst);
    assert_eq!(host.review_with(&owner, "tamper", never), Err(CANCELLED));
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    host.stage(&owner, summary_draft(&profile, SUMMARY), "destroy".into()).unwrap();
    mode.store(2, Ordering::SeqCst);
    let generation = *session.generation.borrow();
    assert_eq!(host.review_with(&owner, "destroy", never), Err(CANCELLED));
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    assert!(main.owner.destroyed());
    assert_eq!(*session.generation.borrow(), generation + 1);
    assert_eq!(host.review_with(&owner, "destroy", never), Err(STALE));
    assert!(host.stage(&owner, summary_draft(&profile, SUMMARY), "after".into()).is_err());
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

#[test]
fn host_turns_native_presenter_rejects_receipt_for_another_summary() {
    let (_dir, session, profile) = lifecycle_session();
    let main = Main::attach(&mut None, "main", "main", 42, || session.clone()).unwrap();
    let owner = main.owner.clone();
    let receipt = Arc::new(Mutex::new(None::<Vec<u16>>));
    let calls = Arc::new(AtomicUsize::new(0));
    let r = receipt.clone();
    let c = calls.clone();
    let host = HostTurns::new(main.clone(), move |owner: usize, units: &[u16], live: Live| {
        c.fetch_add(1, Ordering::SeqCst);
        let old = r.lock().unwrap().clone();
        let r2 = r.clone();
        presenter::confirm_with(owner, units, live, move |_owner, doc, live| {
            assert!(live());
            if let Some(old) = old {
                Some(old)
            } else {
                *r2.lock().unwrap() = Some(doc.units.clone());
                Some(doc.units.clone())
            }
        })
    });
    host.stage(&owner, summary_draft(&profile, "第一份摘要 / SUMMARY-A"), "first".into()).unwrap();
    let posts = Arc::new(AtomicUsize::new(0));
    let p = posts.clone();
    let result = host.review_with(&owner, "first", move |_, _, body| {
        p.fetch_add(1, Ordering::SeqCst);
        assert!(String::from_utf8_lossy(body).contains("SUMMARY-A"));
        Ok(|| Ok((200, answer("first-ok").into_bytes())))
    });
    assert_eq!(result, Ok("first-ok".into()));
    assert_eq!(posts.load(Ordering::SeqCst), 1);

    host.stage(&owner, summary_draft(&profile, "第二份摘要 / SUMMARY-B"), "second".into()).unwrap();
    assert_eq!(host.review_with(&owner, "second", never), Err(CANCELLED));
    assert_eq!(posts.load(Ordering::SeqCst), 1);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(*session.generation.borrow(), 2);
}

#[test]
fn host_turns_native_presenter_discards_late_reply_after_window_loss() {
    let (_dir, session, profile) = lifecycle_session();
    let main = Main::attach(&mut None, "main", "main", 42, || session.clone()).unwrap();
    let owner = main.owner.clone();
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let host = HostTurns::new(main.clone(), move |owner: usize, units: &[u16], live: Live| {
        c.fetch_add(1, Ordering::SeqCst);
        presenter::confirm_with(owner, units, live, |_owner, doc, live| {
            assert!(live());
            Some(doc.units.clone())
        })
    });
    host.stage(&owner, summary_draft(&profile, SUMMARY), "late".into()).unwrap();
    let destroy = main.clone();
    let generation = *session.generation.borrow();
    let result = host.review_with(&owner, "late", move |_, _, _| {
        Ok(move || {
            destroy.destroy();
            Ok((200, answer("late-reply-must-not-surface").into_bytes()))
        })
    });
    assert_eq!(result, Err("byok_after_handoff"));
    assert!(main.owner.destroyed());
    assert_eq!(*session.generation.borrow(), generation + 1);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(host.cancel(&owner, "late").is_err());
}

fn wiring_gate() -> Arc<(Mutex<(bool, bool)>, Condvar)> {
    Arc::new((Mutex::new((false, false)), Condvar::new()))
}

fn wiring_enter(gate: &(Mutex<(bool, bool)>, Condvar)) {
    let mut state = gate.0.lock().unwrap();
    state.0 = true;
    gate.1.notify_all();
}

fn wiring_wait_release(gate: &(Mutex<(bool, bool)>, Condvar)) {
    let mut state = gate.0.lock().unwrap();
    while !state.1 {
        state = gate.1.wait(state).unwrap();
    }
}

fn wiring_release(gate: &(Mutex<(bool, bool)>, Condvar)) {
    let mut state = gate.0.lock().unwrap();
    state.1 = true;
    gate.1.notify_all();
}

fn wiring_wait_entered(gate: &(Mutex<(bool, bool)>, Condvar), timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    let mut state = gate.0.lock().unwrap();
    while !state.0 {
        let Some(left) = deadline.checked_duration_since(Instant::now()) else { return false; };
        let (next, _) = gate.1.wait_timeout(state, left).unwrap();
        state = next;
    }
    true
}

#[test]
fn host_turns_wiring_attach_reuses_owner_and_replaces_old() {
    let (_dir, old_session, old_profile) = lifecycle_session();
    let (_new_dir, new_session, new_profile) = lifecycle_session();
    let host = TurnHost::new_with(approve_units);
    let old = host.attach("main", "main", 42, || old_session.clone()).unwrap();
    let current = host.current().unwrap();
    assert!(old.owner().same(&current.owner()));
    assert!(Arc::ptr_eq(&old.main_shared(), &current.main_shared()));
    let forged = Window::main("main", 42).unwrap();
    assert!(!old.owner().same(&forged));

    old.stage(turn_draft(&old_profile), "old".into()).unwrap();
    let old_generation = *old_session.generation.borrow();
    let old_main = old.main_shared();
    let new = host.attach("main", "main", 42, || new_session.clone()).unwrap();
    assert!(old.owner().destroyed());
    assert!(!new.owner().destroyed());
    assert!(!old.owner().same(&new.owner()));
    assert_eq!(*old_session.generation.borrow(), old_generation + 1);
    assert_eq!(*new_session.generation.borrow(), 0);
    assert!(host.current().unwrap().owner().same(&new.owner()));
    assert!(old.stage(turn_draft(&old_profile), "again".into()).is_err());
    assert!(old.cancel("old").is_err());
    assert!(new.review_with("old", never).is_err());

    // An old Destroyed callback carries only its own Main; it never removes or
    // revokes the replacement, and repeated callbacks stay idempotent.
    host.destroy(&old_main);
    assert!(host.current().is_some());
    assert!(host.current().unwrap().owner().same(&new.owner()));
    assert_eq!(*new_session.generation.borrow(), 0);
    new.stage(turn_draft(&new_profile), "new".into()).unwrap();
    assert_eq!(
        new.review_with("new", |_, _, _| Ok(|| Ok((200, answer("new-ok").into_bytes())))),
        Ok("new-ok".into())
    );

    // A wrong webview label never replaces the current host instance.
    assert!(host.attach("aux", "main", 42, || new_session.clone()).is_err());
    assert!(host.current().unwrap().owner().same(&new.owner()));

    // The production constructor wires the native presenter to the same Main.
    let native = TurnHost::new_native();
    let (_native_dir, native_session, native_profile) = lifecycle_session();
    let native_instance = native.attach("main", "main", 42, || native_session.clone()).unwrap();
    assert!(!native_instance.owner().destroyed());
    native_instance.stage(turn_draft(&native_profile), "native-ticket".into()).unwrap();
    let generation = *native_session.generation.borrow();
    assert!(!native_instance.cancel("native-ticket").unwrap());
    assert_eq!(*native_session.generation.borrow(), generation + 1);
    let generation = *native_session.generation.borrow();
    native.destroy(&native_instance.main_shared());
    assert!(native.current().is_none());
    assert_eq!(*native_session.generation.borrow(), generation + 1);
}

#[test]
fn host_turns_wiring_cancel_close_destroy_and_reopen() {
    let (_dir, session, profile) = lifecycle_session();
    let host = TurnHost::new_with(approve_units);
    let first = host.attach("main", "main", 42, || session.clone()).unwrap();
    first.stage(turn_draft(&profile), "cancel".into()).unwrap();
    let generation = *session.generation.borrow();
    assert!(!first.cancel("cancel").unwrap());
    assert_eq!(*session.generation.borrow(), generation + 1);
    assert!(first.cancel("cancel").is_err());
    // Cancelling one ticket leaves the same trusted instance usable for another.
    first.stage(turn_draft(&profile), "alive".into()).unwrap();
    assert_eq!(
        first.review_with("alive", |_, _, _| Ok(|| Ok((200, answer("still-ok").into_bytes())))),
        Ok("still-ok".into())
    );

    // Explicit close invalidates/closes the holder without destroying the owner;
    // the next attach replaces it cleanly.
    first.stage(turn_draft(&profile), "close".into()).unwrap();
    let generation = *session.generation.borrow();
    first.close().unwrap();
    assert!(!first.owner().destroyed());
    assert_eq!(*session.generation.borrow(), generation + 1);
    assert!(first.stage(turn_draft(&profile), "after-close".into()).is_err());
    assert!(first.cancel("close").is_err());
    assert!(first.close().is_err());
    assert!(host.current().is_some());

    let (_dir2, session2, profile2) = lifecycle_session();
    let second = host.attach("main", "main", 42, || session2.clone()).unwrap();
    assert!(first.owner().destroyed());
    assert!(!second.owner().destroyed());
    assert!(host.current().unwrap().owner().same(&second.owner()));
    let second_main = second.main_shared();
    let generation = *session2.generation.borrow();
    host.destroy(&second_main);
    assert!(host.current().is_none());
    assert!(second.owner().destroyed());
    assert_eq!(*session2.generation.borrow(), generation + 1);
    host.destroy(&second_main);
    assert_eq!(*session2.generation.borrow(), generation + 1);
    assert!(second.stage(turn_draft(&profile2), "dead".into()).is_err());

    // Reopen on the same label/HWND with a fresh Session/HostTurns.
    let (_dir3, session3, profile3) = lifecycle_session();
    let third = host.attach("main", "main", 42, || session3.clone()).unwrap();
    assert!(!third.owner().destroyed());
    assert!(!first.owner().same(&third.owner()));
    assert!(!second.owner().same(&third.owner()));
    assert!(host.current().unwrap().owner().same(&third.owner()));
    assert!(second.stage(turn_draft(&profile2), "old-token".into()).is_err());
    third.stage(turn_draft(&profile3), "reopened".into()).unwrap();
    let generation = *session3.generation.borrow();
    assert_eq!(
        third.review_with("reopened", |_, _, _| Ok(|| Ok((200, answer("reopened-ok").into_bytes())))),
        Ok("reopened-ok".into())
    );
    assert_eq!(*session3.generation.borrow(), generation);
}

#[test]
fn host_turns_wiring_keeps_listing_lifecycle_isolated() {
    let (_listing_dir, listing_session, listing_profile) = lifecycle_session();
    let (_turn_dir, turn_session, turn_profile) = lifecycle_session();
    let mut listing_current = None;
    let listing_main = Main::attach(&mut listing_current, "main", "main", 42, || listing_session.clone()).unwrap();
    let listing = super::https::models::tickets::HostTickets::new(listing_main.clone(), approve_listing);
    let host = TurnHost::new_with(approve_units);
    let turn = host.attach("main", "main", 42, || turn_session.clone()).unwrap();
    listing.stage(&listing_profile.key_ref, "listing".into()).unwrap();
    turn.stage(turn_draft(&turn_profile), "turn".into()).unwrap();
    let listing_generation = *listing_session.generation.borrow();
    let turn_generation = *turn_session.generation.borrow();

    turn.cancel("turn").unwrap();
    assert_eq!(*turn_session.generation.borrow(), turn_generation + 1);
    assert_eq!(*listing_session.generation.borrow(), listing_generation);

    let (_turn2_dir, turn2_session, turn2_profile) = lifecycle_session();
    let turn2 = host.attach("main", "main", 42, || turn2_session.clone()).unwrap();
    assert_eq!(*listing_session.generation.borrow(), listing_generation);
    listing.cancel("listing").unwrap();
    assert_eq!(*listing_session.generation.borrow(), listing_generation + 1);
    assert_eq!(*turn2_session.generation.borrow(), 0);

    // Listing replacement/destroy never clears or revokes the turn host state.
    let (_listing2_dir, listing2_session, _) = lifecycle_session();
    let listing2_main = Main::attach(&mut listing_current, "main", "main", 42, || listing2_session.clone()).unwrap();
    assert_eq!(*listing_session.generation.borrow(), listing_generation + 2);
    assert!(host.current().unwrap().owner().same(&turn2.owner()));
    turn2.stage(turn_draft(&turn2_profile), "turn2".into()).unwrap();
    let turn2_generation = *turn2_session.generation.borrow();
    assert_eq!(
        turn2.review_with("turn2", |_, _, _| Ok(|| Ok((200, answer("turn2-ok").into_bytes())))),
        Ok("turn2-ok".into())
    );
    assert_eq!(*turn2_session.generation.borrow(), turn2_generation);
    assert_eq!(*listing2_session.generation.borrow(), 0);

    // Destroying the turn owner never revokes the listing owner/session.
    host.destroy(&turn2.main_shared());
    assert!(host.current().is_none());
    assert_eq!(*listing2_session.generation.borrow(), 0);
    assert!(!listing2_main.owner.destroyed());
    let listing2 = super::https::models::tickets::HostTickets::new(listing2_main, approve_listing);
    listing2.stage(&listing_profile.key_ref, "listing2".into()).unwrap();
    let listing2_generation = *listing2_session.generation.borrow();
    listing2.cancel("listing2").unwrap();
    assert_eq!(*listing2_session.generation.borrow(), listing2_generation + 1);
}

#[test]
fn host_turns_wiring_modal_runs_outside_locks_and_destroy_cancels_it() {
    let (_dir, session, profile) = lifecycle_session();
    let gate = wiring_gate();
    let presenter = {
        let gate = gate.clone();
        move |_: usize, doc: &[u16], _: Live| {
            wiring_enter(&gate);
            wiring_wait_release(&gate);
            Some(doc.to_vec())
        }
    };
    let host = Arc::new(TurnHost::new_with(presenter));
    let instance = host.attach("main", "main", 42, || session.clone()).unwrap();
    instance.stage(turn_draft(&profile), "modal".into()).unwrap();
    let generation = *session.generation.borrow();
    let main = instance.main_shared();
    let review_instance = instance.clone();
    let mut review_thread = Some(std::thread::spawn(move || review_instance.review_with("modal", never)));
    assert!(wiring_wait_entered(&gate, Duration::from_secs(2)), "presenter did not start");

    // The host state remains readable while the modal presenter is blocked.
    let probe_host = host.clone();
    let (probe_tx, probe_rx) = std::sync::mpsc::channel();
    let probe_thread = std::thread::spawn(move || {
        let _ = probe_tx.send(probe_host.current().is_some());
    });
    if !probe_rx.recv_timeout(Duration::from_secs(2)).unwrap_or(false) {
        wiring_release(&gate);
        if let Some(thread) = review_thread.take() {
            let _ = thread.join();
        }
        let _ = probe_thread.join();
        panic!("host state lock was held across the modal presenter");
    }
    probe_thread.join().unwrap();

    // Destroying the owner/current host does not wait for the modal presenter;
    // the live predicate flips and its late acceptance is rejected.
    let destroy_host = host.clone();
    let destroy_main = main.clone();
    let (destroy_tx, destroy_rx) = std::sync::mpsc::channel();
    let mut destroy_thread = Some(std::thread::spawn(move || {
        destroy_host.destroy(&destroy_main);
        let _ = destroy_tx.send(());
    }));
    if destroy_rx.recv_timeout(Duration::from_secs(2)).is_err() {
        wiring_release(&gate);
        if let Some(thread) = review_thread.take() {
            let _ = thread.join();
        }
        if let Some(thread) = destroy_thread.take() {
            let _ = thread.join();
        }
        panic!("destroy waited for the modal presenter");
    }
    destroy_thread.take().unwrap().join().unwrap();
    assert!(host.current().is_none());
    assert!(instance.owner().destroyed());
    assert_eq!(*session.generation.borrow(), generation + 1);
    wiring_release(&gate);
    let review_result = review_thread.take().unwrap().join().unwrap();
    assert_eq!(review_result, Err(CANCELLED));
    assert!(host.current().is_none());

    // Reopen after the modal was cancelled; the released gate lets the fake
    // presenter approve immediately, without any real dialog.
    let (_dir2, session2, profile2) = lifecycle_session();
    let reopened = host.attach("main", "main", 42, || session2.clone()).unwrap();
    reopened.stage(turn_draft(&profile2), "reopened".into()).unwrap();
    assert_eq!(
        reopened.review_with("reopened", |_, _, _| Ok(|| Ok((200, answer("after-modal").into_bytes())))),
        Ok("after-modal".into())
    );
}

fn assert_failed_replacement_blocks_old_confirmation() {
    let (_dir, session, profile) = lifecycle_session();
    let main = Main::attach(&mut None, "main", "main", 42, || session.clone()).unwrap();
    let owner = main.owner.clone();
    let entered = Arc::new(std::sync::Barrier::new(2));
    let release = Arc::new(std::sync::Barrier::new(2));
    let live_slot: Arc<Mutex<Option<Live>>> = Arc::new(Mutex::new(None));
    let confirmations = Arc::new(AtomicUsize::new(0));
    let presenter_entered = entered.clone();
    let presenter_release = release.clone();
    let presenter_live = live_slot.clone();
    let host = Arc::new(HostTurns::new(main.clone(), move |_: usize, doc: &[u16], live: Live| {
        if confirmations.fetch_add(1, Ordering::SeqCst) == 0 {
            *presenter_live.lock().unwrap() = Some(live);
            presenter_entered.wait();
            presenter_release.wait();
        } else {
            assert!(live());
        }
        Some(doc.to_vec())
    }));
    host.stage(&owner, turn_draft(&profile), "old".into()).unwrap();
    let old_generation = *session.generation.borrow();
    let posted = Arc::new(AtomicUsize::new(0));
    let posted_review = posted.clone();
    let host_review = host.clone();
    let owner_review = owner.clone();
    std::thread::scope(|scope| {
        let review = scope.spawn(move || {
            host_review.review_with(&owner_review, "old", move |_, _, _| {
                let posted = posted_review;
                Ok(move || {
                    posted.fetch_add(1, Ordering::SeqCst);
                    Ok((200, answer("old-must-not-send").into_bytes()))
                })
            })
        });
        entered.wait();
        let live = live_slot.lock().unwrap().clone().expect("old confirmation did not expose live");
        assert!(live());
        session.store.fail_reads.store(true, Ordering::SeqCst);
        let failed = host.stage(&owner, turn_draft(&profile), "failed".into());
        session.store.fail_reads.store(false, Ordering::SeqCst);
        let live_after_failure = live();
        let generation_after_failure = *session.generation.borrow();
        let old_unaddressable = host.cancel(&owner, "old").is_err();
        release.wait();
        let review_result = review.join().unwrap();
        assert_eq!(failed, Err(STORE));
        assert_eq!(posted.load(Ordering::SeqCst), 0, "invalidated confirmation must not send");
        assert_eq!(review_result, Err(CANCELLED));
        assert!(!live_after_failure, "failed replacement must revoke the old confirmation");
        assert_eq!(generation_after_failure, old_generation + 1);
        assert!(old_unaddressable, "failed replacement must leave the old ticket unaddressable");
    });
    // Recovery: the same host can still prepare and send one new confirmation normally.
    host.stage(&owner, turn_draft(&profile), "new".into()).unwrap();
    let generation = *session.generation.borrow();
    assert_eq!(
        host.review_with(&owner, "new", |_, _, _| Ok(|| Ok((200, answer("new-ok").into_bytes())))),
        Ok("new-ok".into())
    );
    assert_eq!(*session.generation.borrow(), generation);
    assert!(host.cancel(&owner, "old").is_err());
    assert!(host.cancel(&owner, "new").is_err());
}

fn assert_rejected_replacement_text_revokes_old_confirmation(text: String) {
    let (_dir, session, profile) = lifecycle_session();
    let main = Main::attach(&mut None, "main", "main", 42, || session.clone()).unwrap();
    let owner = main.owner.clone();
    let entered = Arc::new(std::sync::Barrier::new(2));
    let release = Arc::new(std::sync::Barrier::new(2));
    let live_slot: Arc<Mutex<Option<Live>>> = Arc::new(Mutex::new(None));
    let confirmations = Arc::new(AtomicUsize::new(0));
    let presenter_entered = entered.clone();
    let presenter_release = release.clone();
    let presenter_live = live_slot.clone();
    let host = Arc::new(HostTurns::new(main.clone(), move |_: usize, doc: &[u16], live: Live| {
        if confirmations.fetch_add(1, Ordering::SeqCst) == 0 {
            *presenter_live.lock().unwrap() = Some(live);
            presenter_entered.wait();
            presenter_release.wait();
        } else {
            assert!(live());
        }
        Some(doc.to_vec())
    }));
    host.stage(&owner, turn_draft(&profile), "old".into()).unwrap();
    let old_generation = *session.generation.borrow();
    let posted = Arc::new(AtomicUsize::new(0));
    let posted_review = posted.clone();
    let host_review = host.clone();
    let owner_review = owner.clone();
    std::thread::scope(|scope| {
        let review = scope.spawn(move || {
            host_review.review_with(&owner_review, "old", move |_, _, _| {
                let posted = posted_review;
                Ok(move || {
                    posted.fetch_add(1, Ordering::SeqCst);
                    Ok((200, answer("old-must-not-send").into_bytes()))
                })
            })
        });
        entered.wait();
        let live = live_slot.lock().unwrap().clone().expect("old confirmation did not expose live");
        assert!(live());
        let rejected = host.stage(&owner, super::super::Draft { key_ref: profile.key_ref.clone(), text }, "rejected".into());
        let live_after = live();
        let generation_after = *session.generation.borrow();
        let old_unaddressable = host.cancel(&owner, "old").is_err();
        release.wait();
        let review_result = review.join().unwrap();
        assert_eq!(rejected, Err(INVALID));
        assert_eq!(posted.load(Ordering::SeqCst), 0, "rejected replacement must not send the old confirmation");
        assert_eq!(review_result, Err(CANCELLED));
        assert!(!live_after, "rejected replacement must revoke the old confirmation");
        assert_eq!(generation_after, old_generation + 1);
        assert!(old_unaddressable, "rejected replacement must leave the old ticket unaddressable");
    });
    host.stage(&owner, turn_draft(&profile), "new".into()).unwrap();
    assert_eq!(
        host.review_with(&owner, "new", |_, _, _| Ok(|| Ok((200, answer("new-ok").into_bytes())))),
        Ok("new-ok".into())
    );
}

#[test]
fn host_turns_rejected_replacement_text_revokes_old_confirmation_without_send() {
    assert_rejected_replacement_text_revokes_old_confirmation("nul\0text".into());
    assert_rejected_replacement_text_revokes_old_confirmation(format!("known {KEY}"));
}

fn assert_unauthorized_stage_does_not_change_existing_turn() {
    let (_dir, session, profile) = lifecycle_session();
    let main = Main::attach(&mut None, "main", "main", 42, || session.clone()).unwrap();
    let host = HostTurns::new(main.clone(), approve_units);
    host.stage(&main.owner, turn_draft(&profile), "kept".into()).unwrap();
    let generation = *session.generation.borrow();
    let forged = Window::main("main", 42).unwrap();
    assert!(!main.owner.same(&forged));
    assert_eq!(host.stage(&forged, turn_draft(&profile), "forged".into()), Err(STALE));
    assert_eq!(host.stage(&forged, super::super::Draft { key_ref: profile.key_ref.clone(), text: "nul\0text".into() }, "forged-nul".into()), Err(STALE));
    assert_eq!(host.stage(&forged, super::super::Draft { key_ref: profile.key_ref.clone(), text: format!("known {KEY}") }, "forged-secret".into()), Err(STALE));
    assert_eq!(host.close(&forged), Err(STALE));
    assert_eq!(host.cancel(&forged, "kept"), Err(STALE));
    assert_eq!(host.review_with(&forged, "kept", never), Err(STALE));
    assert_eq!(*session.generation.borrow(), generation);
    assert!(!main.owner.destroyed());
    assert_eq!(
        host.review_with(&main.owner, "kept", |_, _, _| Ok(|| Ok((200, answer("kept-ok").into_bytes())))),
        Ok("kept-ok".into())
    );
}

fn assert_failed_replacement_keeps_listing_isolated() {
    let (_listing_dir, listing_session, listing_profile) = lifecycle_session();
    let (_turn_dir, turn_session, turn_profile) = lifecycle_session();
    let mut listing_current = None;
    let listing_main = Main::attach(&mut listing_current, "main", "main", 42, || listing_session.clone()).unwrap();
    let mut turn_current = None;
    let turn_main = Main::attach(&mut turn_current, "main", "main", 42, || turn_session.clone()).unwrap();
    let listing = super::https::models::tickets::HostTickets::new(listing_main.clone(), approve_listing);
    let turn = HostTurns::new(turn_main.clone(), approve_units);
    listing.stage(&listing_profile.key_ref, "list".into()).unwrap();
    turn.stage(&turn_main.owner, turn_draft(&turn_profile), "old".into()).unwrap();
    let listing_generation = *listing_session.generation.borrow();
    let turn_generation = *turn_session.generation.borrow();
    turn_session.store.fail_reads.store(true, Ordering::SeqCst);
    let failed = turn.stage(&turn_main.owner, turn_draft(&turn_profile), "failed".into());
    turn_session.store.fail_reads.store(false, Ordering::SeqCst);
    assert_eq!(failed, Err(STORE));
    assert_eq!(*turn_session.generation.borrow(), turn_generation + 1);
    assert_eq!(*listing_session.generation.borrow(), listing_generation);
    assert!(turn.cancel(&turn_main.owner, "old").is_err());
    listing.cancel("list").unwrap();
    assert_eq!(*listing_session.generation.borrow(), listing_generation + 1);
    listing.stage(&listing_profile.key_ref, "list-new".into()).unwrap();
    assert_eq!(*listing_session.generation.borrow(), listing_generation + 2);
    turn.stage(&turn_main.owner, turn_draft(&turn_profile), "new".into()).unwrap();
    assert_eq!(
        turn.review_with(&turn_main.owner, "new", |_, _, _| Ok(|| Ok((200, answer("new-ok").into_bytes())))),
        Ok("new-ok".into())
    );
    assert_eq!(*turn_session.generation.borrow(), turn_generation + 2);
}

#[test]
fn host_turns_failed_replacement_revokes_old_confirmation_without_send() {
    assert_failed_replacement_blocks_old_confirmation();
}

#[test]
fn host_turns_unauthorized_and_listing_isolation_with_failed_replacement() {
    assert_unauthorized_stage_does_not_change_existing_turn();
    assert_failed_replacement_keeps_listing_isolated();
}


const NATIVE_DIALOG_TITLE: &str = "Plinth · 仅发送一次？ / Send once?";
const NATIVE_DIALOG_BODY_ID: i32 = 101;
const NATIVE_DIALOG_CANCEL_ID: i32 = 2; // IDCANCEL

struct NativeDialogLookup {
    owner: *mut std::ffi::c_void,
    thread: u32,
    process: u32,
    dialog: *mut std::ffi::c_void,
}

unsafe extern "system" fn native_dialog_lookup(
    hwnd: *mut std::ffi::c_void,
    lparam: isize,
) -> i32 {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetClassNameW, GetWindow, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
        GW_OWNER,
    };
    let lookup = &mut *(lparam as *mut NativeDialogLookup);
    if !lookup.dialog.is_null() {
        return 0;
    }
    let mut process = 0u32;
    let thread = GetWindowThreadProcessId(hwnd, &mut process);
    if thread != lookup.thread || process != lookup.process {
        return 1;
    }
    if GetWindow(hwnd, GW_OWNER) != lookup.owner || IsWindowVisible(hwnd) == 0 {
        return 1;
    }
    let mut class = [0u16; 32];
    let class_len = GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32);
    if class_len <= 0
        || String::from_utf16_lossy(&class[..class_len as usize]) != "#32770"
    {
        return 1;
    }
    let mut title = [0u16; 128];
    let title_len = GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32);
    if title_len <= 0
        || String::from_utf16_lossy(&title[..title_len as usize]) != NATIVE_DIALOG_TITLE
    {
        return 1;
    }
    lookup.dialog = hwnd;
    0
}

unsafe extern "system" fn close_worker_thread_windows(
    hwnd: *mut std::ffi::c_void,
    _lparam: isize,
) -> i32 {
    use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};
    let _ = PostMessageW(hwnd, WM_CLOSE, 0, 0);
    1
}

#[test]
#[ignore = "requires an isolated interactive Windows desktop; synthetic MemorySecrets only"]
fn native_dialog_shows_full_lf_unicode_snapshot_and_cancel_sends_nothing() {
    use std::ptr::null_mut;
    use windows_sys::Win32::{
        System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
        UI::WindowsAndMessaging::{
            BM_CLICK, CreateWindowExW, DestroyWindow, EnumThreadWindows, GetClassNameW,
            GetDlgCtrlID, GetDlgItem, GetParent, GetWindowTextLengthW, GetWindowTextW,
            GetWindowThreadProcessId, IDCANCEL, IsWindow, IsWindowVisible, PostMessageW,
            SW_SHOWNOACTIVATE, ShowWindow, WM_CLOSE, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
        },
    };

    if std::env::var("PLINTH_BYOK_NATIVE_DIALOG_ISOLATED")
        .ok()
        .as_deref()
        != Some("1")
    {
        panic!(
            "refusing to open the real Win32 confirmation dialog outside an isolated desktop; \
             set PLINTH_BYOK_NATIVE_DIALOG_ISOLATED=1 inside a private/isolated Windows desktop"
        );
    }

    struct CloseWindows {
        dialog: *mut std::ffi::c_void,
        owner: Arc<AtomicUsize>,
        thread: Arc<AtomicUsize>,
    }
    impl Drop for CloseWindows {
        fn drop(&mut self) {
            unsafe {
                if !self.dialog.is_null() {
                    let mut process = 0u32;
                    let thread = windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(
                        self.dialog,
                        &mut process,
                    );
                    if thread != 0 && process == std::process::id() {
                        let _ = windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
                            self.dialog,
                            windows_sys::Win32::UI::WindowsAndMessaging::WM_CLOSE,
                            0,
                            0,
                        );
                    }
                }
                let owner = self.owner.load(Ordering::SeqCst) as *mut std::ffi::c_void;
                let thread_id = self.thread.load(Ordering::SeqCst) as u32;
                if !owner.is_null() && thread_id != 0 {
                    let mut process = 0u32;
                    let thread = windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(
                        owner,
                        &mut process,
                    );
                    if thread == thread_id && process == std::process::id() {
                        let _ = windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
                            owner,
                            windows_sys::Win32::UI::WindowsAndMessaging::WM_CLOSE,
                            0,
                            0,
                        );
                    }
                    let _ = windows_sys::Win32::UI::WindowsAndMessaging::EnumThreadWindows(
                        thread_id,
                        Some(close_worker_thread_windows),
                        0,
                    );
                }
            }
        }
    }

    const EDITED: &str = "  编辑后摘要：首行中文😼\n第二行𠮷多字节  \n末尾😼  ";
    const EXPECTED: &str = "POST https://synthetic.invalid/v1/chat/completions\r\n模型 / Model: \"Model-A\"\r\n单条文本 / Only this text:\r\n  编辑后摘要：首行中文😼\r\n第二行𠮷多字节  \r\n末尾😼  \r\n--- 全文结束 / END ---";
    let expected: Vec<u16> = EXPECTED.encode_utf16().collect();
    let snapshot = confirmation::Document::new(
        "https://synthetic.invalid/v1/chat/completions",
        "Model-A",
        EDITED,
    )
    .unwrap();
    assert_eq!(snapshot.units, expected, "independent expectation matches host snapshot");

    let (_dir, session, profile) = lifecycle_session();
    let owner_slot = Arc::new(AtomicUsize::new(0));
    let worker_thread = Arc::new(AtomicUsize::new(0));
    let post_calls = Arc::new(AtomicUsize::new(0));

    let result = std::thread::scope(|scope| {
        let mut guard = CloseWindows {
            dialog: null_mut(),
            owner: owner_slot.clone(),
            thread: worker_thread.clone(),
        };
        let worker_owner = owner_slot.clone();
        let worker_thread_id = worker_thread.clone();
        let worker_posts = post_calls.clone();
        let worker = scope.spawn(move || {
            unsafe {
                worker_thread_id.store(GetCurrentThreadId() as usize, Ordering::SeqCst);
                let class: Vec<u16> = "STATIC".encode_utf16().chain([0]).collect();
                let title: Vec<u16> = "Plinth BYOK native dialog test owner".encode_utf16().chain([0]).collect();
                let hwnd = CreateWindowExW(
                    0,
                    class.as_ptr(),
                    title.as_ptr(),
                    WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                    80,
                    80,
                    480,
                    320,
                    null_mut(),
                    null_mut(),
                    GetModuleHandleW(std::ptr::null()),
                    std::ptr::null(),
                );
                assert!(!hwnd.is_null(), "owner window must be created");
                worker_owner.store(hwnd as usize, Ordering::SeqCst);
                ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                let main = Main::attach(&mut None, "main", "main", hwnd as usize, || session.clone()).unwrap();
                let owner = main.owner.clone();
                let host = HostTurns::new_native(main.clone());
                host.stage(&owner, summary_draft(&profile, EDITED), "native-lf".into()).unwrap();
                let result = host.review_with(
                    &owner,
                    "native-lf",
                    move |_, _, _| -> Result<fn() -> Result<(u16, Vec<u8>)>> {
                        worker_posts.fetch_add(1, Ordering::SeqCst);
                        panic!("post_once must not be called after Cancel");
                    },
                );
                host.destroy();
                let _ = DestroyWindow(hwnd);
                worker_owner.store(0, Ordering::SeqCst);
                worker_thread_id.store(0, Ordering::SeqCst);
                result
            }
        });

        let deadline = Instant::now() + Duration::from_secs(8);
        let dialog = loop {
            let tid = worker_thread.load(Ordering::SeqCst) as u32;
            let owner = owner_slot.load(Ordering::SeqCst) as *mut std::ffi::c_void;
            if tid != 0 && !owner.is_null() {
                let mut lookup = NativeDialogLookup {
                    owner,
                    thread: tid,
                    process: std::process::id(),
                    dialog: null_mut(),
                };
                unsafe {
                    EnumThreadWindows(
                        tid,
                        Some(native_dialog_lookup),
                        &mut lookup as *mut NativeDialogLookup as isize,
                    );
                }
                if !lookup.dialog.is_null() {
                    break lookup.dialog;
                }
            }
            if worker.is_finished() {
                break null_mut();
            }
            assert!(Instant::now() < deadline, "native confirmation dialog did not appear");
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(!dialog.is_null(), "native confirmation dialog must open");
        guard.dialog = dialog;

        let mut dialog_process = 0u32;
        let dialog_thread = unsafe { GetWindowThreadProcessId(dialog, &mut dialog_process) };
        assert_eq!(
            dialog_thread,
            worker_thread.load(Ordering::SeqCst) as u32,
            "dialog must belong to this test's worker thread"
        );
        assert_eq!(dialog_process, std::process::id(), "dialog must belong to this process");

        let edit = unsafe { GetDlgItem(dialog, NATIVE_DIALOG_BODY_ID) };
        let cancel = unsafe { GetDlgItem(dialog, IDCANCEL) };
        assert!(!edit.is_null(), "native dialog must contain the body edit control");
        assert!(!cancel.is_null(), "native dialog must contain Cancel");
        assert_eq!(unsafe { GetDlgCtrlID(edit) }, NATIVE_DIALOG_BODY_ID);
        assert_eq!(unsafe { GetDlgCtrlID(cancel) }, NATIVE_DIALOG_CANCEL_ID);
        assert_eq!(unsafe { GetParent(edit) }, dialog);
        assert_eq!(unsafe { GetParent(cancel) }, dialog);
        let mut edit_process = 0u32;
        let edit_thread = unsafe { GetWindowThreadProcessId(edit, &mut edit_process) };
        assert_eq!(edit_thread, dialog_thread);
        assert_eq!(edit_process, std::process::id());
        let window_class = |hwnd: *mut std::ffi::c_void| -> String {
            let mut name = [0u16; 32];
            let n = unsafe { GetClassNameW(hwnd, name.as_mut_ptr(), name.len() as i32) };
            assert!(n > 0, "window class must be readable");
            String::from_utf16_lossy(&name[..n as usize])
        };
        assert_eq!(window_class(edit), "Edit");
        assert_eq!(window_class(cancel), "Button");
        assert_ne!(
            unsafe { IsWindowVisible(edit) },
            0,
            "body edit control must be visible on the isolated desktop"
        );

        let body_deadline = Instant::now() + Duration::from_secs(8);
        let observed = loop {
            let len = unsafe { GetWindowTextLengthW(edit) };
            if len > 0 {
                let mut text = vec![0u16; len as usize + 1];
                let copied = unsafe { GetWindowTextW(edit, text.as_mut_ptr(), len + 1) };
                assert_eq!(copied, len, "full body text must be readable");
                text.truncate(len as usize);
                if text == expected {
                    break text;
                }
            }
            assert!(
                Instant::now() < body_deadline,
                "native dialog did not show the full edited snapshot"
            );
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(
            observed, expected,
            "LF/Unicode snapshot must display completely and untrimmed"
        );
        let shown = String::from_utf16(&observed).unwrap();
        assert!(shown.contains("  编辑后摘要：首行中文😼\r\n第二行𠮷多字节  \r\n末尾😼  "));

        let cancel_len = unsafe { GetWindowTextLengthW(cancel) };
        assert!(cancel_len > 0, "Cancel label must be readable");
        let mut cancel_text = vec![0u16; cancel_len as usize + 1];
        assert_eq!(
            unsafe { GetWindowTextW(cancel, cancel_text.as_mut_ptr(), cancel_len + 1) },
            cancel_len
        );
        cancel_text.truncate(cancel_len as usize);
        assert_eq!(String::from_utf16_lossy(&cancel_text), "取消 / Cancel");

        // Simulate the isolated user clicking only this dialog's default Cancel button before Send.
        assert_ne!(
            unsafe { PostMessageW(cancel, BM_CLICK, 0, 0) },
            0,
            "Cancel button click must queue"
        );
        let close_deadline = Instant::now() + Duration::from_secs(8);
        while unsafe { IsWindow(dialog) } != 0 {
            assert!(
                Instant::now() < close_deadline,
                "native dialog did not close after Cancel"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        guard.dialog = null_mut();
        worker.join().unwrap()
    });

    assert_eq!(result, Err(CANCELLED));
    assert_eq!(
        post_calls.load(Ordering::SeqCst),
        0,
        "Cancel before Send must never call post_once"
    );
}

#[test]
fn response_parser_and_next_round_confirmation_preserve_mixed_line_endings() {
    // Provider response content with CRLF, lone CR, LF and a literal backslash-r
    // (two characters: '\\' and 'r') must survive the real response parser byte-for-byte.
    const RETURNED_REPLY: &str = "第一行\r\n第二行\r第三行\n字面\\r不是回车";
    let dir = tempfile::tempdir().unwrap();
    let gate = Gate::new(dir.path(), "SyntheticOnly/turn-mixed-line-endings").unwrap();
    let store = MemorySecrets::default();
    let req = Save {
        base_url: "https://synthetic.invalid/v1".into(),
        model: "Model-A".into(),
        api_key: KEY.into(),
        previous_ref: None,
    };
    let target = gate.run(|| save(&store, req, "a".repeat(43))).unwrap();
    let session = Session {
        gate,
        store,
        generation: watch::channel(0).0,
    };

    // Existing fake response JSON helper encodes the mixed line endings into JSON
    // escapes; verify the input really contains the intended escapes, not raw bytes.
    let response_json = answer(RETURNED_REPLY);
    assert!(!response_json.as_bytes().contains(&b'\r'));
    assert!(!response_json.as_bytes().contains(&b'\n'));
    assert!(response_json.as_bytes().windows(4).any(|w| w == b"\\r\\n"));
    assert!(response_json.as_bytes().windows(2).any(|w| w == b"\\r"));
    assert!(response_json.as_bytes().windows(2).any(|w| w == b"\\n"));
    assert!(response_json.as_bytes().windows(3).any(|w| w == b"\\\\r"));

    // Empty and whitespace-only replies take the existing opaque no-usable-content
    // failure path; non-empty replies keep leading/trailing whitespace and bytes verbatim.
    for blank in ["", " ", "\t\r\n", " \u{3000}\n"] {
        let turn = session.prepare(&target, "Blank probe".into()).unwrap();
        assert_eq!(
            turn.send_verified(
                |doc| Some(doc.units.clone()),
                |_, _, _| Ok(|| Ok((200, answer(blank).into_bytes()))),
            ),
            Err(FAILED)
        );
    }
    const KEPT: &str = "  前后空白\t与换行😼\r\n尾随  ";
    let kept_turn = session.prepare(&target, "Kept probe".into()).unwrap();
    let kept = kept_turn
        .send_verified(
            |doc| Some(doc.units.clone()),
            |_, _, _| Ok(|| Ok((200, answer(KEPT).into_bytes()))),
        )
        .unwrap();
    assert_eq!(kept, KEPT);
    assert_eq!(kept.as_bytes(), KEPT.as_bytes());

    // finish_reason is retained internally only for exact "length"; missing, null,
    // non-string and unknown values remain compatible without altering the answer.
    const LENGTH_TEXT: &str = "  partial\r\n尾随😼  ";
    let length_json = answer_with_finish(LENGTH_TEXT, json!("length"));
    let turn = session.prepare(&target, "Length probe".into()).unwrap();
    let reply = turn
        .send_verified_reply(
            |doc| Some(doc.units.clone()),
            |_, _, _| Ok(|| Ok((200, length_json.into_bytes()))),
        )
        .unwrap();
    assert_eq!(reply.answer, LENGTH_TEXT);
    assert_eq!(reply.answer.as_bytes(), LENGTH_TEXT.as_bytes());
    assert_eq!(reply.finish_reason, Some(FinishReason::Length));
    let wire = reply.wire();
    assert_eq!(
        serde_json::to_value(&wire).unwrap(),
        json!({"answer": LENGTH_TEXT, "finishReason": "length"})
    );
    assert_eq!(
        serde_json::to_string(&wire).unwrap(),
        r#"{"answer":"  partial\r\n尾随😼  ","finishReason":"length"}"#
    );

    for (content, raw) in [
        ("missing finish", answer("missing finish")),
        ("null finish", answer_with_finish("null finish", Value::Null)),
        ("stop finish", answer_with_finish("stop finish", json!("stop"))),
        ("unknown finish", answer_with_finish("unknown finish", json!("content_filter"))),
        ("number finish", answer_with_finish("number finish", json!(7))),
    ] {
        let turn = session.prepare(&target, "Compatible finish probe".into()).unwrap();
        let reply = turn
            .send_verified_reply(
                |doc| Some(doc.units.clone()),
                |_, _, _| Ok(|| Ok((200, raw.into_bytes()))),
            )
            .unwrap();
        assert_eq!(reply.answer, content);
        assert_eq!(reply.answer.as_bytes(), content.as_bytes());
        assert_eq!(reply.finish_reason, None);
        let wire = reply.wire();
        assert_eq!(
            serde_json::to_value(&wire).unwrap(),
            json!({"answer": content})
        );
        assert_eq!(
            serde_json::to_string(&wire).unwrap(),
            format!(r#"{{"answer":"{content}"}}"#)
        );
    }

    for raw in [
        answer_with_finish("", json!("length")),
        answer_with_finish(" \t\r\n", json!("length")),
        answer_with_finish(KEY, json!("length")),
    ] {
        let turn = session.prepare(&target, "Error priority probe".into()).unwrap();
        assert_eq!(
            turn.send_verified_reply(
                |doc| Some(doc.units.clone()),
                |_, _, _| Ok(|| Ok((200, raw.into_bytes()))),
            ),
            Err(FAILED)
        );
    }

    // Exact wire JSON for ordinary mixed line endings/Unicode, plus confirmation
    // cancellation/expiry remaining ahead of any parsed reply metadata.
    let mixed_json = answer_with_finish(RETURNED_REPLY, json!("stop"));
    let turn = session.prepare(&target, "Mixed wire probe".into()).unwrap();
    let mixed_reply = turn
        .send_verified_reply(
            |doc| Some(doc.units.clone()),
            |_, _, _| Ok(|| Ok((200, mixed_json.into_bytes()))),
        )
        .unwrap();
    assert_eq!(mixed_reply.answer, RETURNED_REPLY);
    assert_eq!(mixed_reply.answer.as_bytes(), RETURNED_REPLY.as_bytes());
    assert_eq!(mixed_reply.finish_reason, None);
    let mixed_wire = mixed_reply.wire();
    assert_eq!(
        serde_json::to_value(&mixed_wire).unwrap(),
        json!({"answer": RETURNED_REPLY})
    );
    assert_eq!(
        serde_json::to_string(&mixed_wire).unwrap(),
        r#"{"answer":"第一行\r\n第二行\r第三行\n字面\\r不是回车"}"#
    );

    let cancelled = session.prepare(&target, "Confirmation cancel probe".into()).unwrap();
    assert_eq!(
        cancelled.send_verified_reply(|_| None, never),
        Err(CANCELLED)
    );
    let mut expired = session.prepare(&target, "Confirmation expiry probe".into()).unwrap();
    expired.expires = Instant::now();
    assert_eq!(
        expired.send_verified_reply(|_| panic!("expired"), never),
        Err(STALE)
    );

    // Fixed capability JSON and the exact production build/registration relation.
    assert_eq!(
        serde_json::to_string(&crate::real::cmds::tests::review_capabilities_for_test(true)).unwrap(),
        r#"{"reviewTurnMeta":true}"#
    );
    assert_eq!(
        serde_json::to_string(&crate::real::cmds::tests::review_capabilities_for_test(false)).unwrap(),
        r#"{"reviewTurnMeta":false}"#
    );
    assert_eq!(
        serde_json::to_string(&crate::real::cmds::byok_review_capabilities()).unwrap(),
        r#"{"reviewTurnMeta":false}"#,
        "unit-test builds must report the unavailable branch"
    );
    const CMDS_SRC: &str = include_str!("../../cmds.rs");
    const MOD_SRC: &str = include_str!("../../mod.rs");
    const DEMO_LIB: &str = include_str!("../../../lib.rs");
    // Windows checkouts may convert source files to CRLF; normalize included text
    // so these source assertions match identically on LF and CRLF checkouts.
    let cmds_src = CMDS_SRC.replace("\r\n", "\n");
    let mod_src = MOD_SRC.replace("\r\n", "\n");
    let demo_lib = DEMO_LIB.replace("\r\n", "\n");
    assert!(cmds_src.contains("review_capabilities(cfg!(all(windows, not(test))))"));
    let meta_src = cmds_src
        .split_once("pub async fn byok_review_turn_meta(")
        .and_then(|(_, rest)| rest.split_once("#[tauri::command]\npub fn byok_review_capabilities()"))
        .map(|(meta, _)| meta)
        .expect("meta command source");
    assert!(meta_src.contains("#[cfg(all(windows, not(test)))]"));
    assert!(meta_src.contains("#[cfg(any(not(windows), test))]"));
    assert!(meta_src.contains("instance.review_reply(&req.id)"));
    assert!(meta_src.contains("Err(\"byok_unavailable\".into())"));
    let handler = mod_src
        .split_once("tauri::generate_handler![")
        .and_then(|(_, rest)| rest.split_once("])"))
        .map(|(list, _)| list)
        .expect("real desktop invoke_handler list");
    assert!(handler.contains("cmds::byok_review_capabilities,"));
    assert!(handler.contains("cmds::byok_review_turn_meta,"));
    assert!(!demo_lib.contains("byok_review_capabilities"));
    assert!(!demo_lib.contains("byok_review_turn_meta"));

    // Real response parser in send_verified consumes the JSON bytes through serde_json::from_slice.
    let first_turn = session.prepare(&target, "Initial question".into()).unwrap();
    let returned = first_turn
        .send_verified(
            |doc| Some(doc.units.clone()),
            |_, _, _| Ok(|| Ok((200, answer(RETURNED_REPLY).into_bytes()))),
        )
        .unwrap();
    assert_eq!(returned, RETURNED_REPLY);
    assert_eq!(returned.as_bytes(), RETURNED_REPLY.as_bytes());
    assert_eq!(
        returned.as_bytes().iter().filter(|&&b| b == b'\r').count(),
        2
    );
    assert_eq!(
        returned.as_bytes().iter().filter(|&&b| b == b'\n').count(),
        2
    );
    assert!(returned.contains("\\r"));

    // Build the next round from the actual returned value. Independent expected text
    // uses the literal RETURNED_REPLY constant, not the parser/Document output.
    let next_text = format!(
        "Previous round (selected Q&A)\nUser:\nInitial question\nAssistant:\n{returned}\nCurrent message (round 2):\nEdited draft\nline 2"
    );
    let expected_next = format!(
        "Previous round (selected Q&A)\nUser:\nInitial question\nAssistant:\n{RETURNED_REPLY}\nCurrent message (round 2):\nEdited draft\nline 2"
    );
    assert_eq!(next_text.as_bytes(), expected_next.as_bytes());

    let raw_lf = next_text.matches('\n').count();
    let raw_cr = next_text.matches('\r').count();
    let raw_crlf = next_text.matches("\r\n").count();
    assert_eq!((raw_lf, raw_cr, raw_crlf), (9, 2, 1));
    assert_eq!(
        raw_cr - raw_crlf,
        1,
        "exactly one lone CR in the composed text"
    );

    // Independent confirmation expectation transcribed from the display rules:
    // split only on LF, escape each line (CR -> literal backslash-r), join with CRLF.
    let expected_lines = [
        "POST https://synthetic.invalid/v1/chat/completions",
        "模型 / Model: \"Model-A\"",
        "单条文本 / Only this text:",
        "Previous round (selected Q&A)",
        "User:",
        "Initial question",
        "Assistant:",
        "第一行\\r",
        "第二行\\r第三行",
        "字面\\\\r不是回车",
        "Current message (round 2):",
        "Edited draft",
        "line 2",
        "--- 全文结束 / END ---",
    ];
    let expected_display = expected_lines.join("\r\n");
    assert_eq!(
        expected_lines.len(),
        raw_lf + 5,
        "body has LF+1 lines; lone CR adds no confirmation line"
    );
    assert_eq!(
        expected_display.matches("\r\n").count(),
        raw_lf + 4,
        "each LF (including CRLF's LF) adds one visual line plus four wrapper breaks"
    );
    assert!(
        !expected_display.replace("\r\n", "").contains('\r'),
        "no raw lone CR control in confirmation"
    );
    assert!(expected_display.contains("第一行\\r\r\n"));
    assert!(expected_display.contains("第二行\\r第三行\r\n"));
    assert!(expected_display.contains("字面\\\\r不是回车"));
    let expected_units: Vec<u16> = expected_display.encode_utf16().collect();

    let next_turn = session.prepare(&target, next_text.clone()).unwrap();
    assert_eq!(
        next_turn.endpoint,
        "https://synthetic.invalid/v1/chat/completions"
    );
    let reply = next_turn.send_verified(
        |doc| {
            assert_eq!(
                doc.units, expected_units,
                "confirmation display must match independent mixed-ending expectation"
            );
            assert_eq!(doc.units.iter().filter(|&&u| u == 0).count(), 0);
            Some(doc.units.clone())
        },
        |endpoint, key, bytes| {
            assert_eq!(endpoint, "https://synthetic.invalid/v1/chat/completions");
            assert_eq!(key, KEY);
            // In-memory fake transport exposes raw request-body bytes. Assert them here;
            // this is not a TLS/network wire, receive_one_request, or wire_tls execution.
            assert!(!bytes.contains(&b'\r'));
            assert!(!bytes.contains(&b'\n'));
            assert!(bytes.windows(2).any(|w| w == b"\\r"));
            assert!(bytes.windows(2).any(|w| w == b"\\n"));
            assert!(bytes.windows(2).any(|w| w == b"\\\\"));
            let decoded: Value = serde_json::from_slice(bytes).unwrap();
            assert_eq!(decoded["model"], "Model-A");
            assert_eq!(decoded["stream"].as_bool(), Some(false));
            assert_eq!(decoded["messages"][0]["role"], "user");
            let content = decoded["messages"][0]["content"].as_str().unwrap();
            assert_eq!(content, expected_next.as_str());
            assert_eq!(content.as_bytes(), expected_next.as_bytes());
            assert_eq!(
                content.as_bytes().iter().filter(|&&b| b == b'\r').count(),
                2
            );
            assert_eq!(
                content.as_bytes().iter().filter(|&&b| b == b'\n').count(),
                9
            );
            Ok(|| Ok((200, answer("ok").into_bytes())))
        },
    );
    assert_eq!(reply, Ok("ok".into()));
}

#[test]
fn round2_selected_reference_rejects_stale_or_single_cr_escape_receipt_then_cancel_needs_fresh_ticket() {
    struct ConfirmationState {
        expected: Option<Vec<u16>>,
        mode: u8,
        last_approved: Option<Vec<u16>>,
        seen: Vec<Vec<u16>>,
        tampered: Option<Vec<u16>>,
        confirm_calls: usize,
        tamper_calls: usize,
    }

    fn check_request(body: &[u8], expected_content: &str) {
        assert!(!body.contains(&b'\r'));
        assert!(!body.contains(&b'\n'));
        let decoded: serde_json::Value = serde_json::from_slice(body).unwrap();
        assert_eq!(decoded["model"], "Model-A");
        assert_eq!(decoded["stream"].as_bool(), Some(false));
        assert_eq!(decoded["messages"][0]["role"], "user");
        let content = decoded["messages"][0]["content"].as_str().unwrap();
        assert_eq!(content, expected_content);
        assert_eq!(content.as_bytes(), expected_content.as_bytes());
    }

    const ROUND1_TEXT: &str = "第一轮问题";
    const ROUND2_CURRENT: &str = "第二轮正文";
    const ROUND1_REPLY: &str = "第一轮回答\r\n第二行\r第三行\n字面\\r不是回车";
    const ROUND2_REPLY: &str = "第二轮最终回答";

    let expected_round1: Vec<u16> = [
        "POST https://synthetic.invalid/v1/chat/completions",
        "模型 / Model: \"Model-A\"",
        "单条文本 / Only this text:",
        ROUND1_TEXT,
        "--- 全文结束 / END ---",
    ]
    .join("\r\n")
    .encode_utf16()
    .collect();

    let expected_round2: Vec<u16> = [
        "POST https://synthetic.invalid/v1/chat/completions",
        "模型 / Model: \"Model-A\"",
        "单条文本 / Only this text:",
        "Previous round (selected Q&A)",
        "User:",
        ROUND1_TEXT,
        "Assistant:",
        "第一轮回答\\r",
        "第二行\\r第三行",
        "字面\\\\r不是回车",
        "Current message (round 2):",
        ROUND2_CURRENT,
        "--- 全文结束 / END ---",
    ]
    .join("\r\n")
    .encode_utf16()
    .collect();

    let (_dir, session, profile) = lifecycle_session();
    let main = Main::attach(&mut None, "main", "main", 42, || session.clone()).unwrap();
    let owner = main.owner.clone();

    let state = Arc::new(Mutex::new(ConfirmationState {
        expected: None,
        mode: 0,
        last_approved: None,
        seen: Vec::new(),
        tampered: None,
        confirm_calls: 0,
        tamper_calls: 0,
    }));
    let presenter_state = state.clone();
    let host = HostTurns::new(main.clone(), move |_owner: usize, units: &[u16], live: Live| {
        assert!(live());
        let mut st = presenter_state.lock().unwrap();
        st.confirm_calls += 1;
        st.seen.push(units.to_vec());
        let matches = match st.expected.as_ref() {
            Some(expected) => units == expected.as_slice(),
            None => false,
        };
        match st.mode {
            0 => {
                if !matches {
                    return None;
                }
                let receipt = units.to_vec();
                st.last_approved = Some(receipt.clone());
                Some(receipt)
            }
            1 => {
                assert!(st.last_approved.is_some(), "old receipt must exist");
                st.last_approved.clone()
            }
            2 => {
                if !matches {
                    return None;
                }
                let needle: Vec<u16> = "第一轮回答".encode_utf16().collect();
                let pos = units
                    .windows(needle.len())
                    .position(|window| window == needle.as_slice())
                    .expect("round 2 reply prefix must exist");
                let slash = pos + needle.len();
                assert_eq!(units[slash], b'\\' as u16);
                assert_eq!(units[slash + 1], b'r' as u16);
                let mut tampered = units.to_vec();
                tampered[slash + 1] = b'n' as u16;
                st.tampered = Some(tampered.clone());
                st.tamper_calls += 1;
                Some(tampered)
            }
            _ => panic!("unknown confirmation mode"),
        }
    });

    let posts = Arc::new(AtomicUsize::new(0));
    let waits = Arc::new(AtomicUsize::new(0));
    let bodies = Arc::new(Mutex::new(Vec::<Vec<u8>>::new()));

    // Round 1: HostTurns + fake transport returns the actual reply used below.
    {
        let mut st = state.lock().unwrap();
        st.expected = Some(expected_round1.clone());
        st.mode = 0;
    }
    host.stage(&owner, summary_draft(&profile, ROUND1_TEXT), "round-1".into()).unwrap();
    let post1 = posts.clone();
    let wait1 = waits.clone();
    let bodies1 = bodies.clone();
    let round1_reply = host
        .review_with(&owner, "round-1", move |endpoint, key, body| {
            assert_eq!(endpoint, "https://synthetic.invalid/v1/chat/completions");
            assert_eq!(key, KEY);
            post1.fetch_add(1, Ordering::SeqCst);
            bodies1.lock().unwrap().push(body.to_vec());
            Ok(move || {
                wait1.fetch_add(1, Ordering::SeqCst);
                Ok((200, answer(ROUND1_REPLY).into_bytes()))
            })
        })
        .unwrap();
    assert_eq!(round1_reply, ROUND1_REPLY);
    assert_eq!(posts.load(Ordering::SeqCst), 1);
    assert_eq!(waits.load(Ordering::SeqCst), 1);
    check_request(&bodies.lock().unwrap()[0], ROUND1_TEXT);
    {
        let st = state.lock().unwrap();
        assert_eq!(st.confirm_calls, 1);
        assert_eq!(st.seen.len(), 1);
        assert_eq!(st.seen[0].as_slice(), expected_round1.as_slice());
        assert_eq!(st.last_approved.as_deref(), Some(expected_round1.as_slice()));
    }

    // Round 2 explicitly selects the completed round; expected text is independent.
    let round2_text = format!(
        "Previous round (selected Q&A)\nUser:\n{ROUND1_TEXT}\nAssistant:\n{round1_reply}\nCurrent message (round 2):\n{ROUND2_CURRENT}"
    );
    let expected_round2_text = format!(
        "Previous round (selected Q&A)\nUser:\n{ROUND1_TEXT}\nAssistant:\n{ROUND1_REPLY}\nCurrent message (round 2):\n{ROUND2_CURRENT}"
    );
    assert_eq!(round2_text.as_bytes(), expected_round2_text.as_bytes());

    // Misuse the previous round's confirmation receipt on this second round.
    {
        let mut st = state.lock().unwrap();
        st.expected = Some(expected_round2.clone());
        st.mode = 1;
    }
    host.stage(&owner, summary_draft(&profile, round2_text.as_str()), "round-2-old-receipt".into()).unwrap();
    let before_posts = posts.load(Ordering::SeqCst);
    let before_waits = waits.load(Ordering::SeqCst);
    let reject_post = posts.clone();
    let reject_wait = waits.clone();
    let result = host.review_with(&owner, "round-2-old-receipt", move |_, _, _| {
        reject_post.fetch_add(1, Ordering::SeqCst);
        Ok(move || {
            reject_wait.fetch_add(1, Ordering::SeqCst);
            Ok((200, answer("must-not-send").into_bytes()))
        })
    });
    assert_eq!(result, Err(CANCELLED));
    assert_eq!(posts.load(Ordering::SeqCst), before_posts);
    assert_eq!(waits.load(Ordering::SeqCst), before_waits);
    assert_eq!(host.review_with(&owner, "round-2-old-receipt", never), Err(STALE));
    {
        let st = state.lock().unwrap();
        assert_eq!(st.confirm_calls, 2);
        assert_eq!(st.seen[1].as_slice(), expected_round2.as_slice());
        assert_eq!(st.last_approved.as_deref(), Some(expected_round1.as_slice()));
    }

    // Change exactly one UTF-16 code unit: the 'r' in the escaped CR of the second-round receipt.
    {
        let mut st = state.lock().unwrap();
        st.expected = Some(expected_round2.clone());
        st.mode = 2;
    }
    host.stage(&owner, summary_draft(&profile, round2_text.as_str()), "round-2-cr-tamper".into()).unwrap();
    let reject_post = posts.clone();
    let reject_wait = waits.clone();
    let result = host.review_with(&owner, "round-2-cr-tamper", move |_, _, _| {
        reject_post.fetch_add(1, Ordering::SeqCst);
        Ok(move || {
            reject_wait.fetch_add(1, Ordering::SeqCst);
            Ok((200, answer("must-not-send").into_bytes()))
        })
    });
    assert_eq!(result, Err(CANCELLED));
    assert_eq!(posts.load(Ordering::SeqCst), before_posts);
    assert_eq!(waits.load(Ordering::SeqCst), before_waits);
    assert_eq!(host.review_with(&owner, "round-2-cr-tamper", never), Err(STALE));
    {
        let st = state.lock().unwrap();
        assert_eq!(st.confirm_calls, 3);
        assert_eq!(st.tamper_calls, 1);
        let tampered = st.tampered.clone().expect("tamper presenter must run");
        assert_eq!(tampered.len(), expected_round2.len());
        let diffs: Vec<usize> = tampered
            .iter()
            .zip(expected_round2.iter())
            .enumerate()
            .filter_map(|(i, (a, b))| if a != b { Some(i) } else { None })
            .collect();
        assert_eq!(diffs.len(), 1, "exactly one UTF-16 code unit changed");
        let idx = diffs[0];
        assert_eq!(expected_round2[idx], b'r' as u16);
        assert_eq!(tampered[idx], b'n' as u16);
    }

    // Cancelling a prepared ticket makes the old ticket unusable.
    host.stage(&owner, summary_draft(&profile, round2_text.as_str()), "round-2-cancel".into()).unwrap();
    assert_eq!(host.cancel(&owner, "round-2-cancel").unwrap(), false);
    assert_eq!(host.cancel(&owner, "round-2-cancel"), Err(STALE));
    assert_eq!(host.review_with(&owner, "round-2-cancel", never), Err(STALE));
    assert_eq!(posts.load(Ordering::SeqCst), before_posts);
    assert_eq!(waits.load(Ordering::SeqCst), before_waits);
    assert_eq!(state.lock().unwrap().confirm_calls, 3);

    // A newly prepared ticket needs an exact fresh receipt and may submit once.
    {
        let mut st = state.lock().unwrap();
        st.expected = Some(expected_round2.clone());
        st.mode = 0;
    }
    host.stage(&owner, summary_draft(&profile, round2_text.as_str()), "round-2-reprepared".into()).unwrap();
    let post2 = posts.clone();
    let wait2 = waits.clone();
    let bodies2 = bodies.clone();
    let result = host.review_with(&owner, "round-2-reprepared", move |endpoint, key, body| {
        assert_eq!(endpoint, "https://synthetic.invalid/v1/chat/completions");
        assert_eq!(key, KEY);
        post2.fetch_add(1, Ordering::SeqCst);
        bodies2.lock().unwrap().push(body.to_vec());
        Ok(move || {
            wait2.fetch_add(1, Ordering::SeqCst);
            Ok((200, answer(ROUND2_REPLY).into_bytes()))
        })
    });
    assert_eq!(result, Ok(ROUND2_REPLY.to_string()));
    assert_eq!(posts.load(Ordering::SeqCst), 2);
    assert_eq!(waits.load(Ordering::SeqCst), 2);
    {
        let captured = bodies.lock().unwrap();
        assert_eq!(captured.len(), 2);
        check_request(&captured[0], ROUND1_TEXT);
        check_request(&captured[1], round2_text.as_str());
    }
    {
        let st = state.lock().unwrap();
        assert_eq!(st.confirm_calls, 4);
        assert_eq!(st.seen.len(), 4);
        assert_eq!(st.seen[0].as_slice(), expected_round1.as_slice());
        assert_eq!(st.seen[1].as_slice(), expected_round2.as_slice());
        assert_eq!(st.seen[2].as_slice(), expected_round2.as_slice());
        assert_eq!(st.seen[3].as_slice(), expected_round2.as_slice());
        assert_eq!(st.last_approved.as_deref(), Some(expected_round2.as_slice()));
        assert_eq!(st.tamper_calls, 1);
    }
    assert_eq!(host.review_with(&owner, "round-2-reprepared", never), Err(STALE));
    assert_eq!(host.cancel(&owner, "round-2-reprepared"), Err(STALE));
    assert_eq!(posts.load(Ordering::SeqCst), 2);
    assert_eq!(waits.load(Ordering::SeqCst), 2);
}

#[test]
fn fixed_vector_memory_confirmation_and_request_wire_match() {
    // In-memory production serialization + confirmation document check only.
    // DOM textContent normalization (CRLF/CR -> LF) is a WebView expectation and
    // is intentionally not mixed into these Rust UTF-16/UTF-8 assertions.
    const FIXED_MODEL: &str = r#"模型/甲-"A""#;
    const FIXED_KEY: &str = "synthetic-byok-loopback-only";
    const FIXED_ENDPOINT: &str = "https://127.0.0.1:9443/team/%E7%94%B2/v1/chat/completions";
    const A1_DRAFT: &str = "第一轮问题";
    const A2_REPLY: &str = "第一轮回答\r\n第二行\r第三行\n字面\\r不是回车";
    const A3_ROUND2_RAW: &str = "Previous round (selected Q&A)\nUser:\n第一轮问题\nAssistant:\n第一轮回答\r\n第二行\r第三行\n字面\\r不是回车\nCurrent message (round 2):\n第二轮正文";
    const R2_REPLY: &str = "第二轮最终回答";
    const A2_HASH: &str = "74f06d63f64a93ae99359344cb313750feb609457e201ecb30f606c09f379ade";
    const A3_HASH: &str = "2de672ca4aca1766704d0577df79a8cf4a8a4d9d618864ff2fefb9fa6ee1c8cf";
    const A5_HASH: &str = "e256b609252bc86662ca7bcc9a4144318a226e5d4eccfef9045b30373180f7e5";
    const A7_HASH: &str = "81a35e83fa961fb0210d834093ed604bf704a8cab8322a08eb86586a7fef6a67";
    const A8_HASH: &str = "c58f405af9b9d34f7a0987d45d4bd70f34d6de845925f96afa0ed23c3e084dc3";

    fn utf16le_stats(units: &[u16]) -> (usize, usize, String) {
        let mut bytes = Vec::with_capacity(units.len() * 2);
        for unit in units {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        (units.len(), bytes.len(), plinth_core::hash::sha256_bytes(&bytes))
    }

    let dir = tempfile::tempdir().unwrap();
    let gate = Gate::new(dir.path(), "SyntheticOnly/fixed-vector-memory-575").unwrap();
    let store = MemorySecrets::default();
    let req = Save {
        base_url: "https://127.0.0.1:9443/team/甲/v1/".into(),
        model: FIXED_MODEL.into(),
        api_key: FIXED_KEY.into(),
        previous_ref: None,
    };
    let profile = gate.run(|| save(&store, req, "a".repeat(43))).unwrap();
    let session = Session { gate, store, generation: watch::channel(0).0 };
    assert_eq!(A2_REPLY.as_bytes().len(), 57);
    assert_eq!(plinth_core::hash::sha256_bytes(A2_REPLY.as_bytes()), A2_HASH);
    assert_eq!(A3_ROUND2_RAW.as_bytes().len(), 163);
    assert_eq!(plinth_core::hash::sha256_bytes(A3_ROUND2_RAW.as_bytes()), A3_HASH);

    let first_reply_json = answer_with_finish(A2_REPLY, json!("length"));
    let first_turn = session.prepare(&profile, A1_DRAFT.into()).unwrap();
    let first_result = first_turn
        .send_verified_reply(
            |doc| {
                let (units, bytes, sha) = utf16le_stats(&doc.units);
                assert_eq!((units, bytes, sha.as_str()), (139usize, 278usize, A7_HASH));
                Some(doc.units.clone())
            },
            move |endpoint, key, body| {
                assert_eq!(endpoint, FIXED_ENDPOINT);
                assert_eq!(key, FIXED_KEY);
                assert_eq!(body.len(), 100);
                assert!(!body.contains(&b'\r'));
                assert!(!body.contains(&b'\n'));
                let value: Value = serde_json::from_slice(body).unwrap();
                assert_eq!(value["model"].as_str(), Some(FIXED_MODEL));
                assert_eq!(value["stream"].as_bool(), Some(false));
                assert_eq!(value["messages"][0]["role"].as_str(), Some("user"));
                let decoded = value["messages"][0]["content"].as_str().unwrap();
                assert_eq!(decoded, A1_DRAFT);
                assert_eq!(decoded.as_bytes().len(), 15);
                assert_eq!(plinth_core::hash::sha256_bytes(decoded.as_bytes()), A5_HASH);
                Ok(move || Ok((200, first_reply_json.into_bytes())))
            },
        )
        .unwrap();
    assert_eq!(first_result.answer, A2_REPLY);
    assert_eq!(first_result.answer.as_bytes(), A2_REPLY.as_bytes());
    assert_eq!(plinth_core::hash::sha256_bytes(first_result.answer.as_bytes()), A2_HASH);
    assert_eq!(first_result.finish_reason, Some(FinishReason::Length));

    let second_reply_json = answer(R2_REPLY);
    let second_turn = session.prepare(&profile, A3_ROUND2_RAW.into()).unwrap();
    let second_result = second_turn
        .send_verified_reply(
            |doc| {
                let (units, bytes, sha) = utf16le_stats(&doc.units);
                assert_eq!((units, bytes, sha.as_str()), (254usize, 508usize, A8_HASH));
                Some(doc.units.clone())
            },
            move |endpoint, key, body| {
                assert_eq!(endpoint, FIXED_ENDPOINT);
                assert_eq!(key, FIXED_KEY);
                assert_eq!(body.len(), 259);
                assert!(!body.contains(&b'\r'));
                assert!(!body.contains(&b'\n'));
                let value: Value = serde_json::from_slice(body).unwrap();
                assert_eq!(value["model"].as_str(), Some(FIXED_MODEL));
                assert_eq!(value["stream"].as_bool(), Some(false));
                assert_eq!(value["messages"][0]["role"].as_str(), Some("user"));
                let decoded = value["messages"][0]["content"].as_str().unwrap();
                assert_eq!(decoded.as_bytes(), A3_ROUND2_RAW.as_bytes());
                assert_eq!(decoded.as_bytes().len(), 163);
                assert_eq!(plinth_core::hash::sha256_bytes(decoded.as_bytes()), A3_HASH);
                Ok(move || Ok((200, second_reply_json.into_bytes())))
            },
        )
        .unwrap();
    assert_eq!(second_result.answer, R2_REPLY);
    assert_eq!(second_result.finish_reason, None);
}

#[test]
fn cfg_test_host_prepare_and_cancel_without_real_store_network_or_presenter() {
    // Test-only host path: reuse the existing MemorySecrets/Gate lifecycle fixture
    // and fake presenter. No real credential store, environment, socket/TLS, native
    // dialog window, review, or send path is entered.
    fn must_not_present(_: usize, _: &[u16], _: Live) -> Option<Vec<u16>> {
        panic!("prepare/cancel must not invoke the native presenter or send");
    }
    let (_dir, session, profile) = lifecycle_session();
    let host = TurnHost::new_with(must_not_present);
    let instance = host.attach("main", "main", 42, || session.clone()).unwrap();
    let draft = super::super::Draft { key_ref: profile.key_ref.clone(), text: TEXT.into() };
    let generation = *session.generation.borrow();
    let id = instance.prepare(draft).unwrap();
    assert_eq!(id.len(), 43);
    assert_eq!(*session.generation.borrow(), generation + 1);
    assert_eq!(instance.cancel(&id), Ok(false));
    assert_eq!(*session.generation.borrow(), generation + 2);
    assert_eq!(instance.cancel(&id), Err(STALE));
    assert_eq!(*session.generation.borrow(), generation + 2);
    let generation_before_ab = *session.generation.borrow();
    let ticket_a = instance.prepare(super::super::Draft { key_ref: profile.key_ref.clone(), text: TEXT.into() }).unwrap();
    assert_eq!(ticket_a.len(), 43);
    assert_eq!(*session.generation.borrow(), generation_before_ab + 1);
    let ticket_b = instance.prepare(super::super::Draft { key_ref: profile.key_ref.clone(), text: TEXT.into() }).unwrap();
    assert_eq!(ticket_b.len(), 43);
    assert_eq!(*session.generation.borrow(), generation_before_ab + 2);
    assert_eq!(instance.cancel(&ticket_a), Err(STALE));
    assert_eq!(*session.generation.borrow(), generation_before_ab + 2);
    assert_eq!(instance.cancel(&ticket_b), Ok(false));
    assert_eq!(*session.generation.borrow(), generation_before_ab + 3);
    assert_eq!(instance.cancel(&ticket_b), Err(STALE));
    assert_eq!(*session.generation.borrow(), generation_before_ab + 3);
    assert!(host.current().is_some());
    assert!(!instance.owner().destroyed());
}

use super::host::TurnInstance;
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct TestCommandArgs<T> {
    req: T,
}

fn test_command_prepare<P>(instance: &TurnInstance<P>, envelope: &str) -> std::result::Result<Value, String>
where
    P: Fn(usize, &[u16], Live) -> Option<Vec<u16>> + Send + Sync,
{
    let args: TestCommandArgs<super::super::Draft> =
        serde_json::from_str(envelope).expect("frontend prepare envelope must deserialize via existing Draft type");
    instance.prepare(args.req).map(|id| serde_json::to_value(id).unwrap()).map_err(String::from)
}

fn test_command_cancel<P>(instance: &TurnInstance<P>, envelope: &str) -> std::result::Result<Value, String>
where
    P: Fn(usize, &[u16], Live) -> Option<Vec<u16>> + Send + Sync,
{
    let args: TestCommandArgs<super::super::Ticket> =
        serde_json::from_str(envelope).expect("frontend cancel envelope must deserialize via existing Ticket type");
    instance.cancel(&args.req.id).map(|handed| serde_json::to_value(handed).unwrap()).map_err(String::from)
}

#[test]
fn cfg_test_command_envelope_adapter_prepare_cancel_and_stale() {
    // Test-only command boundary adapter over the same synthetic TurnInstance.
    // It reuses the existing Draft/Ticket serde request types and the existing
    // String/bool command response values; no real credential store, environment,
    // native window, presenter, network, review, or send path is entered.
    fn must_not_present(_: usize, _: &[u16], _: Live) -> Option<Vec<u16>> {
        panic!("command envelope adapter must not invoke native presenter or review");
    }
    let (_dir, session, profile) = lifecycle_session();
    let host = TurnHost::new_with(must_not_present);
    let instance = host.attach("main", "main", 42, || session.clone()).unwrap();
    let generation = *session.generation.borrow();
    let prepare_payload = serde_json::to_string(&json!({
        "req": {"keyRef": profile.key_ref, "text": TEXT}
    })).unwrap();
    let prepared = test_command_prepare(&instance, &prepare_payload).unwrap();
    let ticket = prepared.as_str().expect("prepare must resolve to the serialized ticket string").to_owned();
    assert_eq!(ticket.len(), 43);
    assert_eq!(prepared, json!(ticket.as_str()));
    assert_eq!(*session.generation.borrow(), generation + 1);
    let cancel_payload = serde_json::to_string(&json!({"req": {"id": ticket}})).unwrap();
    assert_eq!(test_command_cancel(&instance, &cancel_payload), Ok(json!(false)));
    assert_eq!(*session.generation.borrow(), generation + 2);
    assert_eq!(test_command_cancel(&instance, &cancel_payload), Err(STALE.to_string()));
    assert_eq!(*session.generation.borrow(), generation + 2);
    assert!(host.current().is_some());
    assert!(!instance.owner().destroyed());
}
