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
        let draft = |key_ref: String| Draft { key_ref, text: TEXT.into(), expected_version: None };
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
                expected_version: None,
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
                expected_version: None,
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
    super::super::Draft { key_ref: profile.key_ref.clone(), text: TEXT.into(), expected_version: None }
}

fn approve_units(_: usize, doc: &[u16], live: Live) -> Option<Vec<u16>> {
    assert!(live());
    Some(doc.to_vec())
}

fn review_guarded_with_reply<P, Wait>(
    host: &HostTurns<P>,
    caller: &Window,
    id: &str,
    post_once: impl FnOnce(&str, &str, &[u8]) -> Result<Wait>,
) -> Result<TurnReply>
where
    P: Fn(usize, &[u16], Live) -> Option<Vec<u16>> + Send + Sync,
    Wait: FnOnce() -> Result<(u16, Vec<u8>)>,
{
    let (pending, handed) = host.take(caller, id)?;
    let live_owner = host.main.owner.clone();
    let deadline = pending.expires;
    let generation = pending.generation;
    let live = host.main.session.generation.subscribe();
    let hwnd = caller.hwnd.get();
    let alive: Live = Arc::new(move || {
        !live_owner.destroyed() && Instant::now() < deadline && *live.borrow() == generation
    });
    let turn = Turn {
        session: host.main.session.as_ref(),
        generation,
        expires: deadline,
        target: pending.target,
        endpoint: pending.endpoint,
        text: pending.text,
        handed: handed.clone(),
    };
    let result = turn.send_verified_reply(|doc| (host.present)(hwnd, &doc.units, alive), post_once);
    host.finish(id, handed, result)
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
    super::super::Draft { key_ref: profile.key_ref.clone(), text: text.into(), expected_version: None }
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
        let rejected = host.stage(&owner, super::super::Draft { key_ref: profile.key_ref.clone(), text, expected_version: None }, "rejected".into());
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
    assert_eq!(host.stage(&forged, super::super::Draft { key_ref: profile.key_ref.clone(), text: "nul\0text".into(), expected_version: None }, "forged-nul".into()), Err(STALE));
    assert_eq!(host.stage(&forged, super::super::Draft { key_ref: profile.key_ref.clone(), text: format!("known {KEY}"), expected_version: None }, "forged-secret".into()), Err(STALE));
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
    let session = Arc::new(Session { gate, store, generation: watch::channel(0).0 });
    assert_eq!(A2_REPLY.as_bytes().len(), 57);
    assert_eq!(plinth_core::hash::sha256_bytes(A2_REPLY.as_bytes()), A2_HASH);
    assert_eq!(A3_ROUND2_RAW.as_bytes().len(), 163);
    assert_eq!(plinth_core::hash::sha256_bytes(A3_ROUND2_RAW.as_bytes()), A3_HASH);

    let mut current = None;
    let main = Main::attach(&mut current, "main", "main", 42, || session.clone()).unwrap();
    let owner = main.owner.clone();
    let phase_seen = Arc::new(AtomicUsize::new(0));
    let host = HostTurns::new(main.clone(), {
        let phase_seen = phase_seen.clone();
        move |owner: usize, units: &[u16], live: Live| {
            assert_eq!(owner, 42);
            assert!(live());
            let (actual_units, bytes, sha) = utf16le_stats(units);
            let phase = phase_seen.fetch_add(1, Ordering::SeqCst);
            if phase == 0 {
                assert_eq!((actual_units, bytes, sha.as_str()), (139usize, 278usize, A7_HASH));
            } else if phase == 1 {
                assert_eq!((actual_units, bytes, sha.as_str()), (254usize, 508usize, A8_HASH));
            } else {
                panic!("unexpected extra confirmation");
            }
            Some(units.to_vec())
        }
    });

    let first_reply_json = answer_with_finish(A2_REPLY, json!("length"));
    let first_version = host.slot_version(&owner).unwrap();
    host.stage_expected(
        &owner,
        super::super::Draft {
            key_ref: profile.key_ref.clone(),
            text: A1_DRAFT.into(),
            expected_version: Some(first_version),
        },
        "fixed-memory-1".into(),
    ).unwrap();
    let first_result = review_guarded_with_reply(&host, &owner, "fixed-memory-1", move |endpoint, key, body| {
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
    }).unwrap();
    assert_eq!(first_result.answer, A2_REPLY);
    assert_eq!(first_result.answer.as_bytes(), A2_REPLY.as_bytes());
    assert_eq!(plinth_core::hash::sha256_bytes(first_result.answer.as_bytes()), A2_HASH);
    assert_eq!(first_result.finish_reason, Some(FinishReason::Length));

    let second_reply_json = answer(R2_REPLY);
    let second_version = host.slot_version(&owner).unwrap();
    host.stage_expected(
        &owner,
        super::super::Draft {
            key_ref: profile.key_ref.clone(),
            text: A3_ROUND2_RAW.into(),
            expected_version: Some(second_version),
        },
        "fixed-memory-2".into(),
    ).unwrap();
    let second_result = review_guarded_with_reply(&host, &owner, "fixed-memory-2", move |endpoint, key, body| {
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
    }).unwrap();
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
    let draft = super::super::Draft { key_ref: profile.key_ref.clone(), text: TEXT.into(), expected_version: None };
    let generation = *session.generation.borrow();
    let id = instance.prepare(draft).unwrap();
    assert_eq!(id.len(), 43);
    assert_eq!(*session.generation.borrow(), generation + 1);
    assert_eq!(instance.cancel(&id), Ok(false));
    assert_eq!(*session.generation.borrow(), generation + 2);
    assert_eq!(instance.cancel(&id), Err(STALE));
    assert_eq!(*session.generation.borrow(), generation + 2);
    let generation_before_ab = *session.generation.borrow();
    let ticket_a = instance.prepare(super::super::Draft { key_ref: profile.key_ref.clone(), text: TEXT.into(), expected_version: None }).unwrap();
    assert_eq!(ticket_a.len(), 43);
    assert_eq!(*session.generation.borrow(), generation_before_ab + 1);
    let ticket_b = instance.prepare(super::super::Draft { key_ref: profile.key_ref.clone(), text: TEXT.into(), expected_version: None }).unwrap();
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

fn versioned_draft(profile: &Profile, token: Option<&str>) -> super::super::Draft {
    super::super::Draft {
        key_ref: profile.key_ref.clone(),
        text: TEXT.into(),
        expected_version: token.map(str::to_owned),
    }
}

#[test]
fn slot_version_conflict_once_has_zero_acceptance_generation_review_and_send() {
    // Stage labels for the old-version write conflict:
    // 1 attempt: the single stage_expected with expectedVersion=v0 below returns Err(STALE).
    // 0 accepted: Err(STALE) plus unchanged version/slot; no Ok result is observed.
    // existing ticket not cleared: slot id/pending/handed snapshot equals pre-conflict.
    // generation unchanged: session generation watch before == after.
    // 0 review: presenter sentinel count stays 0; no review/review_with call is made here.
    // 0 send: stage_expected has no transport branch and this conflict block passes no
    // post closure; no network/TLS is entered. A real transport counter is outside this
    // state-layer unit boundary (recorded in REPORT.txt).
    let (_dir, session, profile) = lifecycle_session();
    let main = Main::attach(&mut None, "main", "main", 42, || session.clone()).unwrap();
    let presented = Arc::new(AtomicUsize::new(0));
    let host = HostTurns::new(main.clone(), {
        let presented = presented.clone();
        move |owner: usize, doc: &[u16], live: Live| {
            presented.fetch_add(1, Ordering::SeqCst);
            approve_units(owner, doc, live)
        }
    });
    let owner = main.owner.clone();
    let v0 = host.slot_version(&owner).unwrap();
    assert!(!v0.is_empty(), "version read directly returns opaque non-empty string");
    assert_eq!(v0, host.slot_version(&owner).unwrap());
    let gen_before_any = *session.generation.borrow();
    // Old caller missing expectedVersion (None), empty or malformed field must be
    // rejected before any state change; no compatibility fallback to legacy stage.
    assert_eq!(host.stage_expected(&owner, versioned_draft(&profile, None), "missing".into()), Err(STALE));
    assert_eq!(host.stage_expected(&owner, versioned_draft(&profile, Some("")), "empty".into()), Err(STALE));
    assert_eq!(host.stage_expected(&owner, versioned_draft(&profile, Some("not-a-version")), "malformed".into()), Err(STALE));
    assert_eq!(host.stage_expected(&owner, versioned_draft(&profile, Some("sv1-0000000000000000-0000000000000000")), "zero-instance".into()), Err(STALE));
    assert_eq!(presented.load(Ordering::SeqCst), 0);
    assert_eq!(*session.generation.borrow(), gen_before_any);
    assert_eq!(host.slot_version(&owner), Ok(v0.clone()));
    assert!(host.state.lock().unwrap().slot.is_none());
    assert_eq!(host.state.lock().unwrap().slot_version, 0);

    assert_eq!(host.stage_expected(&owner, versioned_draft(&profile, Some(v0.as_str())), "A".into()), Ok("A".into()));
    let v1 = host.slot_version(&owner).unwrap();
    assert!(!v1.is_empty());
    assert_ne!(v1, v0);
    let gen_after_a = *session.generation.borrow();
    assert_eq!(gen_after_a, 1);
    let slot_before_conflict = {
        let state = host.state.lock().unwrap();
        let slot = state.slot.as_ref().unwrap();
        (state.slot_version, slot.id.clone(), slot.pending.is_some(), slot.handed.load(Ordering::Acquire))
    };
    assert_eq!(slot_before_conflict, (1, "A".into(), true, false));

    // Both observed version v0. First writer A wins by stage_expected success (sequence 1).
    // Stale B then arrives once with old expected version v0 and is the conflict proof.
    let conflict = host.stage_expected(&owner, versioned_draft(&profile, Some(v0.as_str())), "B-conflict".into());
    assert_eq!(conflict, Err(STALE));
    assert_eq!(presented.load(Ordering::SeqCst), 0, "conflict invokes zero review/presenter");
    assert_eq!(*session.generation.borrow(), gen_after_a, "conflict leaves generation unchanged");
    let slot_after_conflict = {
        let state = host.state.lock().unwrap();
        let slot = state.slot.as_ref().unwrap();
        (state.slot_version, slot.id.clone(), slot.pending.is_some(), slot.handed.load(Ordering::Acquire))
    };
    assert_eq!(slot_after_conflict, slot_before_conflict, "conflict neither accepts nor clears A");
    assert_eq!(host.slot_version(&owner), Ok(v1.clone()), "conflict leaves version unchanged");

    // No automatic retry or rollback: B must explicitly re-fetch and submit a new guarded attempt.
    let observed_after_conflict = host.slot_version(&owner).unwrap();
    assert_eq!(observed_after_conflict, v1);
    assert_eq!(host.stage_expected(&owner, versioned_draft(&profile, Some(observed_after_conflict.as_str())), "B".into()), Ok("B".into()));
    let v2 = host.slot_version(&owner).unwrap();
    assert!(!v2.is_empty());
    assert_ne!(v2, v1);
    assert_ne!(v2, v0);
    let gen_after_b = *session.generation.borrow();
    assert_eq!(gen_after_b, gen_after_a + 1);
    let slot_b = {
        let state = host.state.lock().unwrap();
        let slot = state.slot.as_ref().unwrap();
        (state.slot_version, slot.id.clone(), slot.pending.is_some(), slot.handed.load(Ordering::Acquire))
    };
    assert_eq!(slot_b, (2, "B".into(), true, false));

    // Old A late request (old version v0) and a repeated old version both fail without touching B.
    assert_eq!(host.stage_expected(&owner, versioned_draft(&profile, Some(v0.as_str())), "A-late".into()), Err(STALE));
    assert_eq!(host.stage_expected(&owner, versioned_draft(&profile, Some(v0.as_str())), "A-late-repeat".into()), Err(STALE));
    assert_eq!(presented.load(Ordering::SeqCst), 0);
    assert_eq!(*session.generation.borrow(), gen_after_b);
    let slot_after_late = {
        let state = host.state.lock().unwrap();
        let slot = state.slot.as_ref().unwrap();
        (state.slot_version, slot.id.clone(), slot.pending.is_some(), slot.handed.load(Ordering::Acquire))
    };
    assert_eq!(slot_after_late, slot_b);
    assert_eq!(host.slot_version(&owner), Ok(v2));
}

#[test]
fn slot_version_transitions_failure_config_take_finish_cancel_expire_close_destroy_overflow() {
    // Prepare failure (INVALID) consumes matched version and invalidates/clears exactly once.
    let (_dir, session, profile) = lifecycle_session();
    let main = Main::attach(&mut None, "main", "main", 42, || session.clone()).unwrap();
    let host = HostTurns::new(main.clone(), approve_units);
    let owner = main.owner.clone();
    let v0 = host.slot_version(&owner).unwrap();
    assert!(!v0.is_empty());
    let gen_before_bad = *session.generation.borrow();
    assert_eq!(host.stage_expected(&owner, versioned_draft(&profile, Some(v0.as_str())), "bad".into()), Ok("bad".into()));
    let staged_bad = host.slot_version(&owner).unwrap();
    assert_eq!(host.state.lock().unwrap().slot_version, 1);
    assert_eq!(*session.generation.borrow(), gen_before_bad + 1);
    assert!(host.state.lock().unwrap().slot.is_some());
    // Now stage another with expectedVersion matching v1 but invalid NUL text: INVALID consumes seq2 and clears old slot.
    let gen_before_invalid = *session.generation.borrow();
    let bad_req = super::super::Draft { key_ref: profile.key_ref.clone(), text: "bad\0".into(), expected_version: Some(staged_bad.clone()) };
    assert_eq!(host.stage_expected(&owner, bad_req, "bad-nul".into()), Err(INVALID));
    let v1 = host.slot_version(&owner).unwrap();
    assert_ne!(v1, staged_bad);
    assert_eq!(host.state.lock().unwrap().slot_version, 2);
    assert_eq!(*session.generation.borrow(), gen_before_invalid + 1);
    assert!(host.state.lock().unwrap().slot.is_none());
    assert_eq!(host.stage_expected(&owner, versioned_draft(&profile, Some(v0.as_str())), "bad-old".into()), Err(STALE));
    assert_eq!(host.slot_version(&owner), Ok(v1.clone()));
    assert_eq!(*session.generation.borrow(), gen_before_invalid + 1);

    // Config invalidation (saved profile removed) after slot success consumes version and clears old slot.
    let (_cfg_dir, cfg_session, cfg_profile) = lifecycle_session();
    let cfg_main = Main::attach(&mut None, "main", "main", 42, || cfg_session.clone()).unwrap();
    let cfg_host = HostTurns::new(cfg_main.clone(), approve_units);
    let cfg_owner = cfg_main.owner.clone();
    let cfg_v0 = cfg_host.slot_version(&cfg_owner).unwrap();
    cfg_host.stage_expected(&cfg_owner, versioned_draft(&cfg_profile, Some(cfg_v0.as_str())), "cfg".into()).unwrap();
    let cfg_v1 = cfg_host.slot_version(&cfg_owner).unwrap();
    assert_ne!(cfg_v1, cfg_v0);
    assert_eq!(cfg_host.state.lock().unwrap().slot_version, 1);
    cfg_session.locked(|store| remove(store, KeyRef { key_ref: cfg_profile.key_ref.clone() })).unwrap();
    let cfg_gen = *cfg_session.generation.borrow();
    assert_eq!(cfg_host.stage_expected(&cfg_owner, versioned_draft(&cfg_profile, Some(cfg_v1.as_str())), "cfg-next".into()), Err(STALE));
    let cfg_v2 = cfg_host.slot_version(&cfg_owner).unwrap();
    assert_ne!(cfg_v2, cfg_v1);
    assert_eq!(cfg_host.state.lock().unwrap().slot_version, 2);
    assert_eq!(*cfg_session.generation.borrow(), cfg_gen + 1);
    assert!(cfg_host.state.lock().unwrap().slot.is_none());
    let cfg_gen_now = *cfg_session.generation.borrow();
    assert_eq!(cfg_host.stage_expected(&cfg_owner, versioned_draft(&cfg_profile, Some(cfg_v1.as_str())), "cfg-old".into()), Err(STALE));
    assert_eq!(cfg_host.slot_version(&cfg_owner), Ok(cfg_v2.clone()));
    assert_eq!(*cfg_session.generation.borrow(), cfg_gen_now);

    // Take/review, finish/completion, cancel, expiry, close transitions.
    let (_life_dir, life_session, life_profile) = lifecycle_session();
    let life_main = Main::attach(&mut None, "main", "main", 42, || life_session.clone()).unwrap();
    let life_host = HostTurns::new(life_main.clone(), approve_units);
    let life_owner = life_main.owner.clone();
    let life_v0 = life_host.slot_version(&life_owner).unwrap();
    life_host.stage_expected(&life_owner, versioned_draft(&life_profile, Some(life_v0.as_str())), "T".into()).unwrap();
    let life_v1 = life_host.slot_version(&life_owner).unwrap();
    assert_ne!(life_v1, life_v0);
    assert_eq!(life_host.state.lock().unwrap().slot_version, 1);
    let gen_after_stage = *life_session.generation.borrow();
    assert_eq!(gen_after_stage, 1);
    let mut take_observation = None;
    let result = life_host.review_with(&life_owner, "T", |_, _, _| {
        let token = life_host.slot_version(&life_owner).unwrap();
        let sequence = life_host.state.lock().unwrap().slot_version;
        take_observation = Some((token, sequence));
        Ok(|| Ok((200, answer("taken-ok").into_bytes())))
    });
    assert_eq!(result, Ok("taken-ok".into()));
    let (take_token, take_sequence) = take_observation.unwrap();
    assert!(!take_token.is_empty());
    assert_eq!(take_sequence, 2, "take/handoff entry bumps version");
    assert_ne!(take_token, life_v1, "take/handoff entry bumps version token");
    let life_v3 = life_host.slot_version(&life_owner).unwrap();
    assert_ne!(life_v3, take_token);
    assert_ne!(life_v3, life_v1, "finish/completion bumps version and clears slot");
    assert_eq!(life_host.state.lock().unwrap().slot_version, 3);
    assert_eq!(*life_session.generation.borrow(), gen_after_stage);
    assert!(life_host.state.lock().unwrap().slot.is_none());

    life_host.stage_expected(&life_owner, versioned_draft(&life_profile, Some(life_v3.as_str())), "C".into()).unwrap();
    let life_v4 = life_host.slot_version(&life_owner).unwrap();
    assert_ne!(life_v4, life_v3);
    assert_eq!(life_host.cancel(&life_owner, "C"), Ok(false));
    let life_v5 = life_host.slot_version(&life_owner).unwrap();
    assert_ne!(life_v5, life_v4);
    assert_eq!(life_host.state.lock().unwrap().slot_version, 5);
    let gen_after_cancel = *life_session.generation.borrow();
    assert!(life_host.state.lock().unwrap().slot.is_none());
    assert_eq!(life_host.stage_expected(&life_owner, versioned_draft(&life_profile, Some(life_v4.as_str())), "C-old".into()), Err(STALE));
    assert_eq!(life_host.slot_version(&life_owner), Ok(life_v5.clone()));
    assert_eq!(*life_session.generation.borrow(), gen_after_cancel);

    life_host.stage_expected(&life_owner, versioned_draft(&life_profile, Some(life_v5.as_str())), "E".into()).unwrap();
    let life_v6 = life_host.slot_version(&life_owner).unwrap();
    assert_ne!(life_v6, life_v5);
    {
        let mut state = life_host.state.lock().unwrap();
        let pending = state.slot.as_mut().unwrap().pending.as_mut().unwrap();
        pending.expires = Instant::now();
    }
    life_host.expire("E").unwrap();
    let life_v7 = life_host.slot_version(&life_owner).unwrap();
    assert_ne!(life_v7, life_v6);
    assert_eq!(life_host.state.lock().unwrap().slot_version, 7);
    assert!(life_host.state.lock().unwrap().slot.is_none());
    assert_eq!(life_host.stage_expected(&life_owner, versioned_draft(&life_profile, Some(life_v6.as_str())), "E-old".into()), Err(STALE));
    assert_eq!(life_host.slot_version(&life_owner), Ok(life_v7.clone()));

    life_host.stage_expected(&life_owner, versioned_draft(&life_profile, Some(life_v7.as_str())), "Close".into()).unwrap();
    let life_v8 = life_host.slot_version(&life_owner).unwrap();
    assert_ne!(life_v8, life_v7);
    life_host.close(&life_owner).unwrap();
    {
        let state = life_host.state.lock().unwrap();
        assert_eq!(state.slot_version, 9);
        assert!(state.closed);
        assert!(state.slot.is_none());
    }
    assert_eq!(life_host.slot_version(&life_owner), Err(STALE));
    let life_gen_closed = *life_session.generation.borrow();
    assert_eq!(life_host.stage_expected(&life_owner, versioned_draft(&life_profile, Some(life_v8.as_str())), "Close-old".into()), Err(STALE));
    assert_eq!(*life_session.generation.borrow(), life_gen_closed);
    assert_eq!(life_host.state.lock().unwrap().slot_version, 9);

    // Destroy and rebuild: old instance token (even matching sequence 0) is rejected by fresh host.
    let (_destroy_dir, destroy_session, destroy_profile) = lifecycle_session();
    let destroy_main = Main::attach(&mut None, "main", "main", 42, || destroy_session.clone()).unwrap();
    let destroy_host = HostTurns::new(destroy_main.clone(), approve_units);
    let destroy_owner = destroy_main.owner.clone();
    let destroy_v0 = destroy_host.slot_version(&destroy_owner).unwrap();
    assert!(!destroy_v0.is_empty());
    destroy_host.stage_expected(&destroy_owner, versioned_draft(&destroy_profile, Some(destroy_v0.as_str())), "D".into()).unwrap();
    let destroy_v1 = destroy_host.slot_version(&destroy_owner).unwrap();
    assert_ne!(destroy_v1, destroy_v0);
    let destroy_gen = *destroy_session.generation.borrow();
    destroy_host.destroy();
    assert!(destroy_main.owner.destroyed());
    assert_eq!(*destroy_session.generation.borrow(), destroy_gen + 1);
    {
        let state = destroy_host.state.lock().unwrap();
        assert_eq!(state.slot_version, 2);
        assert!(state.closed);
        assert!(state.slot.is_none());
    }
    assert_eq!(destroy_host.stage_expected(&destroy_owner, versioned_draft(&destroy_profile, Some(destroy_v1.as_str())), "D-old".into()), Err(STALE));
    assert_eq!(destroy_host.slot_version(&destroy_owner), Err(STALE));

    let (_fresh_dir, fresh_session, fresh_profile) = lifecycle_session();
    let fresh_main = Main::attach(&mut None, "main", "main", 42, || fresh_session.clone()).unwrap();
    let fresh_host = HostTurns::new(fresh_main.clone(), approve_units);
    let fresh_gen_before = *fresh_session.generation.borrow();
    let fresh_v0 = fresh_host.slot_version(&fresh_main.owner).unwrap();
    assert!(!fresh_v0.is_empty());
    assert_ne!(fresh_v0, destroy_v0, "rebuilt host must not reuse instance version token");
    // Old instance token with same sequence 0 cannot write to fresh host.
    assert_eq!(fresh_host.stage_expected(&fresh_main.owner, versioned_draft(&fresh_profile, Some(destroy_v0.as_str())), "old-instance".into()), Err(STALE));
    assert_eq!(fresh_host.slot_version(&fresh_main.owner), Ok(fresh_v0.clone()));
    assert_eq!(*fresh_session.generation.borrow(), fresh_gen_before);
    assert_eq!(fresh_host.stage_expected(&fresh_main.owner, versioned_draft(&fresh_profile, Some(fresh_v0.as_str())), "N".into()).unwrap(), "N");
    let fresh_v1 = fresh_host.slot_version(&fresh_main.owner).unwrap();
    assert_ne!(fresh_v1, fresh_v0);
    assert_eq!(fresh_host.state.lock().unwrap().slot_version, 1);

    // Stage at MAX fails STORE before mutation; cleanup transitions at MAX still clear/close without wrap.
    {
        let mut state = fresh_host.state.lock().unwrap();
        assert_eq!(state.slot_version, 1);
        state.slot_version = u64::MAX;
    }
    let max_token = encode_version(fresh_host.instance, u64::MAX);
    let fresh_gen = *fresh_session.generation.borrow();
    assert_eq!(fresh_host.stage_expected(&fresh_main.owner, versioned_draft(&fresh_profile, Some(max_token.as_str())), "Overflow".into()), Err(STORE));
    assert_eq!(fresh_host.slot_version(&fresh_main.owner), Ok(max_token.clone()));
    assert_eq!(*fresh_session.generation.borrow(), fresh_gen);
    {
        let state = fresh_host.state.lock().unwrap();
        let slot = state.slot.as_ref().unwrap();
        assert_eq!(slot.id, "N");
        assert!(slot.pending.is_some());
    }
    assert_eq!(fresh_host.cancel(&fresh_main.owner, "N"), Ok(false));
    assert_eq!(*fresh_session.generation.borrow(), fresh_gen + 1);
    {
        let state = fresh_host.state.lock().unwrap();
        assert_eq!(state.slot_version, u64::MAX);
        assert!(state.slot.is_none());
    }
    // No resurrection at MAX: next stage STORE unchanged; old cancel STALE; close clears/closes at MAX.
    assert_eq!(fresh_host.stage_expected(&fresh_main.owner, versioned_draft(&fresh_profile, Some(max_token.as_str())), "Overflow-again".into()), Err(STORE));
    assert_eq!(fresh_host.cancel(&fresh_main.owner, "N"), Err(STALE));
    fresh_host.close(&fresh_main.owner).unwrap();
    {
        let state = fresh_host.state.lock().unwrap();
        assert_eq!(state.slot_version, u64::MAX);
        assert!(state.closed);
        assert!(state.slot.is_none());
    }

    // Finish at MAX: take and finish must still clear the slot; no residual un-cleanable ticket.
    let (_fin_dir, fin_session, fin_profile) = lifecycle_session();
    let fin_main = Main::attach(&mut None, "main", "main", 42, || fin_session.clone()).unwrap();
    let fin_host = HostTurns::new(fin_main.clone(), approve_units);
    let fin_owner = fin_main.owner.clone();
    let fin_v0 = fin_host.slot_version(&fin_owner).unwrap();
    fin_host.stage_expected(&fin_owner, versioned_draft(&fin_profile, Some(fin_v0.as_str())), "FMAX".into()).unwrap();
    {
        let mut state = fin_host.state.lock().unwrap();
        state.slot_version = u64::MAX;
    }
    let fin_max = encode_version(fin_host.instance, u64::MAX);
    let mut take_at_max = None;
    let fin_result = fin_host.review_with(&fin_owner, "FMAX", |_, _, _| {
        take_at_max = Some(fin_host.slot_version(&fin_owner).unwrap());
        Ok(|| Ok((200, answer("fin-max-ok").into_bytes())))
    });
    assert_eq!(fin_result, Ok("fin-max-ok".into()));
    assert_eq!(take_at_max.unwrap(), fin_max);
    assert_eq!(fin_host.slot_version(&fin_owner), Ok(fin_max));
    {
        let state = fin_host.state.lock().unwrap();
        assert_eq!(state.slot_version, u64::MAX);
        assert!(state.slot.is_none());
    }
    assert_eq!(fin_host.cancel(&fin_owner, "FMAX"), Err(STALE));
    fin_host.close(&fin_owner).unwrap();
    assert!(fin_host.state.lock().unwrap().closed);

    // Expire at MAX still clears a matching expired slot without wrap.
    let (_exp_dir, exp_session, exp_profile) = lifecycle_session();
    let exp_main = Main::attach(&mut None, "main", "main", 42, || exp_session.clone()).unwrap();
    let exp_host = HostTurns::new(exp_main.clone(), approve_units);
    let exp_owner = exp_main.owner.clone();
    let exp_v0 = exp_host.slot_version(&exp_owner).unwrap();
    exp_host.stage_expected(&exp_owner, versioned_draft(&exp_profile, Some(exp_v0.as_str())), "EMAX".into()).unwrap();
    {
        let mut state = exp_host.state.lock().unwrap();
        state.slot_version = u64::MAX;
        let pending = state.slot.as_mut().unwrap().pending.as_mut().unwrap();
        pending.expires = Instant::now();
    }
    exp_host.expire("EMAX").unwrap();
    {
        let state = exp_host.state.lock().unwrap();
        assert_eq!(state.slot_version, u64::MAX);
        assert!(state.slot.is_none());
    }
    assert_eq!(exp_host.cancel(&exp_owner, "EMAX"), Err(STALE));

    // Destroy at MAX remains terminal closed, clears slot, never wraps to 0.
    let (_dmax_dir, dmax_session, dmax_profile) = lifecycle_session();
    let dmax_main = Main::attach(&mut None, "main", "main", 42, || dmax_session.clone()).unwrap();
    let dmax_host = HostTurns::new(dmax_main.clone(), approve_units);
    let dmax_owner = dmax_main.owner.clone();
    let dmax_v0 = dmax_host.slot_version(&dmax_owner).unwrap();
    dmax_host.stage_expected(&dmax_owner, versioned_draft(&dmax_profile, Some(dmax_v0.as_str())), "DMAX".into()).unwrap();
    {
        let mut state = dmax_host.state.lock().unwrap();
        state.slot_version = u64::MAX;
    }
    dmax_host.destroy();
    assert!(dmax_main.owner.destroyed());
    {
        let state = dmax_host.state.lock().unwrap();
        assert_eq!(state.slot_version, u64::MAX);
        assert!(state.closed);
        assert!(state.slot.is_none());
    }
    assert_eq!(dmax_host.stage_expected(&dmax_owner, versioned_draft(&dmax_profile, Some(encode_version(dmax_host.instance, u64::MAX).as_str())), "DMAX-again".into()), Err(STALE));
}

#[test]
fn timing_cancel_during_confirmation_completes_before_post_once_without_send() {
    // Deterministic bounded interleaving for d5961b43 cancel-first: presenter
    // signals entered then waits on a bounded release channel; main thread cancels
    // before release. Late approval must be rejected before post_once; no POST.
    let (_dir, session, profile) = lifecycle_session();
    let main = Main::attach(&mut None, "main", "main", 42, || session.clone()).unwrap();
    let owner = main.owner.clone();
    let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let live_slot: Arc<Mutex<Option<Live>>> = Arc::new(Mutex::new(None));
    let live_slot_presenter = live_slot.clone();
    let release_rx = Mutex::new(release_rx);
    let host = Arc::new(HostTurns::new(main.clone(), move |_: usize, doc: &[u16], live: Live| {
        *live_slot_presenter.lock().unwrap() = Some(live);
        let _ = entered_tx.send(());
        release_rx.lock().unwrap().recv_timeout(Duration::from_secs(2)).expect("bounded confirmation release timed out");
        Some(doc.to_vec())
    }));
    host.stage(&owner, turn_draft(&profile), "cancel-first".into()).unwrap();
    let generation = *session.generation.borrow();
    let posted = Arc::new(AtomicUsize::new(0));
    let posted_review = posted.clone();
    let host_review = host.clone();
    let owner_review = owner.clone();
    std::thread::scope(|scope| {
        let review = scope.spawn(move || {
            host_review.review_with(&owner_review, "cancel-first", move |_, _, _| {
                let posted = posted_review;
                Ok(move || {
                    posted.fetch_add(1, Ordering::SeqCst);
                    Ok((200, answer("must-not-send").into_bytes()))
                })
            })
        });
        if entered_rx.recv_timeout(Duration::from_secs(2)).is_err() {
            let _ = release_tx.send(());
            let _ = review.join();
            panic!("presenter did not enter the bounded confirmation window");
        }
        let live = live_slot.lock().unwrap().clone().expect("presenter did not expose live");
        let live_initial = live();
        let cancel_result = host.cancel(&owner, "cancel-first");
        let live_after_cancel = live();
        let generation_after_cancel = *session.generation.borrow();
        let _ = release_tx.send(());
        let review_result = review.join().expect("review thread did not exit after release");
        assert!(live_initial);
        assert_eq!(cancel_result, Ok(false), "cancel completes before any handoff");
        assert!(!live_after_cancel, "cancel invalidates the confirmation live predicate");
        assert_eq!(generation_after_cancel, generation + 1);
        assert_eq!(review_result, Err(CANCELLED), "late presenter approval is rejected before post_once");
        assert_eq!(posted.load(Ordering::SeqCst), 0, "cancel-first must not enter post_once/post closure");
        assert_eq!(host.cancel(&owner, "cancel-first"), Err(STALE));
    });
}

#[test]
fn timing_target_change_during_confirmation_fails_before_post_once() {
    // Deterministic bounded interleaving for d5961b43 target change before checked.
    // Presenter is blocked on a bounded release channel; successful saved-profile
    // replacement happens before release; late approval must fail STALE with no POST.
    let (_dir, session, profile) = lifecycle_session();
    let main = Main::attach(&mut None, "main", "main", 42, || session.clone()).unwrap();
    let owner = main.owner.clone();
    let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let release_rx = Mutex::new(release_rx);
    let host = Arc::new(HostTurns::new(main.clone(), move |_: usize, doc: &[u16], _live: Live| {
        let _ = entered_tx.send(());
        release_rx.lock().unwrap().recv_timeout(Duration::from_secs(2)).expect("bounded confirmation release timed out");
        Some(doc.to_vec())
    }));
    host.stage(&owner, turn_draft(&profile), "target-confirm".into()).unwrap();
    let posted = Arc::new(AtomicUsize::new(0));
    let posted_review = posted.clone();
    let host_review = host.clone();
    let owner_review = owner.clone();
    std::thread::scope(|scope| {
        let review = scope.spawn(move || {
            host_review.review_with(&owner_review, "target-confirm", move |_, _, _| {
                let posted = posted_review;
                Ok(move || {
                    posted.fetch_add(1, Ordering::SeqCst);
                    Ok((200, answer("must-not-send").into_bytes()))
                })
            })
        });
        if entered_rx.recv_timeout(Duration::from_secs(2)).is_err() {
            let _ = release_tx.send(());
            let _ = review.join();
            panic!("presenter did not enter the bounded confirmation window");
        }
        let replacement = Save {
            base_url: "https://synthetic.invalid/v2".into(),
            model: "Model-B".into(),
            api_key: "synthetic-target-replacement".into(),
            previous_ref: Some(profile.key_ref.clone()),
        };
        let replacement_result = session.locked(|store| save(store, replacement, "c".repeat(43)));
        let generation = *session.generation.borrow();
        let _ = release_tx.send(());
        let review_result = review.join().expect("review thread did not exit after release");
        assert!(replacement_result.is_ok(), "profile replacement itself saves");
        assert_eq!(review_result, Err(STALE), "changed target fails configuration recheck before post");
        assert_eq!(posted.load(Ordering::SeqCst), 0, "target change must not enter post closure under old or new bytes");
        assert_eq!(*session.generation.borrow(), generation);
        assert_eq!(host.cancel(&owner, "target-confirm"), Err(STALE));
    });
}

#[test]
fn timing_target_change_after_first_poll_keeps_old_confirmed_bytes() {
    // Deterministic interleaving for d5961b43 target change after handoff: post_once
    // first returns Wait (handoff marked), then the saved profile is replaced in the
    // wait closure. Captured request must stay the old confirmed snapshot and result
    // is nonwithdrawable byok_after_handoff, never a retargeted send.
    let (_dir, session, profile) = lifecycle_session();
    let main = Main::attach(&mut None, "main", "main", 42, || session.clone()).unwrap();
    let host = HostTurns::new(main.clone(), approve_units);
    let owner = main.owner.clone();
    host.stage(&owner, turn_draft(&profile), "target-late".into()).unwrap();
    let captured: Arc<Mutex<Option<(String, String, Vec<u8>)>>> = Arc::new(Mutex::new(None));
    let captured_post = captured.clone();
    let session_wait = session.clone();
    let old_key_ref = profile.key_ref.clone();
    let result = host.review_with(&owner, "target-late", move |endpoint, key, body| {
        *captured_post.lock().unwrap() = Some((endpoint.to_owned(), key.to_owned(), body.to_vec()));
        Ok(move || {
            let replacement = Save {
                base_url: "https://synthetic.invalid/v2".into(),
                model: "Model-B".into(),
                api_key: "synthetic-target-late".into(),
                previous_ref: Some(old_key_ref.clone()),
            };
            let _ = session_wait.locked(|store| save(store, replacement, "c".repeat(43)))?;
            Ok((200, answer("late-old-confirmed-answer").into_bytes()))
        })
    });
    assert_eq!(result, Err("byok_after_handoff"));
    let (endpoint, key, body) = captured.lock().unwrap().take().expect("post_once called once");
    assert_eq!(endpoint, "https://synthetic.invalid/v1/chat/completions");
    assert_eq!(key, KEY);
    let parsed: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        parsed,
        json!({
            "model": "Model-A",
            "stream": false,
            "messages": [{"role": "user", "content": TEXT}]
        }),
        "first-poll request keeps old confirmed model/text and never adopts new profile"
    );
    assert_eq!(host.cancel(&owner, "target-late"), Err(STALE));
}


#[test]
fn cfg_draft_expected_version_camel_case_reaches_guarded_prepare() {
    // Synthetic Rust test only: real Draft camelCase serde -> TurnInstance::prepare_versioned
    // -> HostTurns::stage_expected. No Tauri command runtime/IPC/network/native dialog.
    let (_dir, session, profile) = lifecycle_session();
    let host = TurnHost::new_with(approve_units);
    let instance = host.attach("main", "main", 42, || session.clone()).unwrap();
    let version = instance.turn_version().unwrap();
    assert!(!version.is_empty(), "opaque version is nonempty");
    let draft: super::super::Draft = serde_json::from_value(json!({
        "keyRef": profile.key_ref.clone(),
        "text": TEXT,
        "expectedVersion": version
    })).expect("camelCase expectedVersion deserializes into Draft");
    let ticket = instance.prepare_versioned(draft).unwrap();
    assert_eq!(ticket.len(), 43);
    let before_version = instance.turn_version().unwrap();
    let before_generation = *session.generation.borrow();
    // Missing expectedVersion deserializes as None and is rejected before state change.
    let missing: super::super::Draft = serde_json::from_value(json!({
        "keyRef": profile.key_ref.clone(),
        "text": TEXT
    })).expect("missing expectedVersion is accepted by serde as None");
    assert_eq!(instance.prepare_versioned(missing), Err(STALE));
    assert_eq!(instance.turn_version(), Ok(before_version.clone()));
    assert_eq!(*session.generation.borrow(), before_generation);
    // The existing ticket was not cleared or replaced by the missing-field conflict.
    assert_eq!(instance.cancel(&ticket), Ok(false));
    // Invalid opaque string also fails before state change.
    let next_version = instance.turn_version().unwrap();
    let bad: super::super::Draft = serde_json::from_value(json!({
        "keyRef": profile.key_ref.clone(),
        "text": TEXT,
        "expectedVersion": "not-a-valid-version"
    })).expect("invalid string still deserializes for guarded rejection");
    let generation_before_bad = *session.generation.borrow();
    assert_eq!(instance.prepare_versioned(bad), Err(STALE));
    assert_eq!(instance.turn_version(), Ok(next_version.clone()));
    assert_eq!(*session.generation.borrow(), generation_before_bad);
    // Wrong snake_case key is not accepted by deny_unknown_fields; camelCase is exact.
    assert!(serde_json::from_value::<super::super::Draft>(json!({
        "keyRef": profile.key_ref.clone(),
        "text": TEXT,
        "expected_version": next_version
    })).is_err());
}


#[cfg(windows)]
fn cfg_explicit_root_identity() -> (Vec<u8>, rustls::ServerConfig) {
    use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
    fn sequence(bytes: &[u8]) -> Vec<u8> {
        let n = u8::try_from(bytes.len()).unwrap();
        let mut out = vec![0x30];
        if n >= 128 {
            out.push(0x81);
        }
        out.push(n);
        out.extend_from_slice(bytes);
        out
    }
    let _ = rustls::crypto::ring::default_provider().install_default();
    let provider = rustls::crypto::CryptoProvider::get_default().unwrap().clone();
    let mut pkcs8 = vec![0x30, 46, 2, 1, 0, 0x30, 5, 6, 3, 43, 101, 112, 4, 34, 4, 32];
    let start = pkcs8.len();
    pkcs8.resize(start + 32, 0);
    provider.secure_random.fill(&mut pkcs8[start..]).unwrap();
    let key = PrivatePkcs8KeyDer::from(pkcs8);
    let signing = rustls::crypto::ring::sign::any_eddsa_type(&key).unwrap();
    let algorithm = b"\x30\x05\x06\x03\x2b\x65\x70";
    let name = b"\x30\x0c\x31\x0a\x30\x08\x06\x03\x55\x04\x03\x0c\x01T";
    let validity = b"\x30\x20\x17\x0d200101000000Z\x18\x0f21000101000000Z";
    let mut body = vec![0xa0, 3, 2, 1, 2, 2, 1, 1];
    body.extend(algorithm);
    body.extend(name);
    body.extend(validity);
    body.extend(name);
    body.extend_from_slice(signing.public_key().unwrap().as_ref());
    body.extend([
        0xa3, 19, 0x30, 17, 0x30, 15, 6, 3, 85, 29, 17, 4, 8, 0x30, 6, 0x87, 4, 127, 0, 0, 1,
    ]);
    let mut signed = sequence(&body);
    let sig = signing
        .choose_scheme(&[rustls::SignatureScheme::ED25519])
        .unwrap()
        .sign(&signed)
        .unwrap();
    assert_eq!(sig.len(), 64);
    signed.extend(algorithm);
    signed.extend([3, 65, 0]);
    signed.extend(sig);
    let der = sequence(&signed);
    let cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![CertificateDer::from(der.clone())], key.into())
        .unwrap();
    (der, cfg)
}

#[cfg(windows)]
fn cfg_explicit_root_reply(text: &str) -> String {
    serde_json::to_string(&json!({
        "choices": [{"message": {"role": "assistant", "content": text}}]
    }))
    .unwrap()
}

#[cfg(windows)]
fn cfg_explicit_root_receive(
    listener: std::net::TcpListener,
    cfg: Arc<rustls::ServerConfig>,
    expected_text: String,
    reply: String,
    connections: Arc<AtomicUsize>,
    posts: Arc<AtomicUsize>,
) {
    use std::io::{ErrorKind, Read, Write};
    use std::time::{Duration, Instant};
    let deadline = Instant::now() + Duration::from_secs(5);
    let (socket, peer) = loop {
        match listener.accept() {
            Ok(pair) => break pair,
            Err(e) if e.kind() == ErrorKind::WouldBlock && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(e) => panic!("expected one loopback connection: {:?}", e.kind()),
        }
    };
    assert!(peer.ip().is_loopback());
    connections.fetch_add(1, Ordering::SeqCst);
    socket.set_nonblocking(false).unwrap();
    socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    socket.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut tls = rustls::StreamOwned::new(
        rustls::ServerConnection::new(cfg).unwrap(),
        socket,
    );
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        assert!(head.len() < 16384);
        let mut byte = [0];
        tls.read_exact(&mut byte).unwrap();
        head.push(byte[0]);
    }
    let mut lines = std::str::from_utf8(&head).unwrap().lines();
    assert!(lines.next() == Some("POST /team/%E7%94%B2/v1/chat/completions HTTP/1.1"));
    let fields: Vec<_> = lines
        .filter(|line| !line.is_empty())
        .map(|line| line.split_once(':').unwrap())
        .collect();
    let header = |name: &str| {
        let mut matches = fields.iter().filter(|(key, _)| key.eq_ignore_ascii_case(name));
        let value = matches.next().unwrap().1.trim();
        assert!(matches.next().is_none());
        value
    };
    let authority = listener.local_addr().unwrap().to_string();
    assert_eq!(header("host"), authority);
    let auth = format!("Bearer {KEY}");
    assert_eq!(header("authorization"), auth);
    assert_eq!(header("content-type"), "application/json");
    assert!(!fields
        .iter()
        .any(|(key, _)| key.eq_ignore_ascii_case("transfer-encoding")));
    let size = header("content-length").parse::<usize>().unwrap();
    assert!(size > 0 && size <= 4096);
    let mut bytes = vec![0; size];
    tls.read_exact(&mut bytes).unwrap();
    posts.fetch_add(1, Ordering::SeqCst);
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    let expected_body = serde_json::to_vec(&json!({
        "model": "Model-A",
        "stream": false,
        "messages": [{"role": "user", "content": expected_text}]
    }))
    .unwrap();
    assert_eq!(bytes, expected_body, "actual TLS received request bytes must equal confirmed text");
    assert_eq!(value["messages"][0]["content"].as_str().unwrap().as_bytes(), expected_text.as_bytes());
    let response = format!(
        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
        reply.len(),
        reply
    );
    tls.write_all(response.as_bytes()).unwrap();
    tls.flush().unwrap();
    assert!(match tls.read(&mut [0]) {
        Ok(n) => n == 0,
        Err(e) => matches!(e.kind(), ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset),
    });
}

#[cfg(windows)]
#[test]
fn cfg_explicit_root_hostturns_round2_edit_reconfirm_and_cancel_zero_post() {
    use std::sync::atomic::AtomicBool;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let (root_der, server_cfg) = cfg_explicit_root_identity();
    let server_cfg = Arc::new(server_cfg);
    let dir = tempfile::tempdir().unwrap();
    let gate = Gate::new(dir.path(), "SyntheticOnly/cfg-explicit-root").unwrap();
    let store = MemorySecrets::default();
    let save_req = Save {
        base_url: format!("https://{addr}/team/甲/v1/"),
        model: "Model-A".into(),
        api_key: KEY.into(),
        previous_ref: None,
    };
    let profile = gate
        .run(|| save(&store, save_req, "a".repeat(43)))
        .unwrap();
    let session = Arc::new(Session {
        gate,
        store,
        generation: watch::channel(0).0,
    });
    let approve = Arc::new(AtomicBool::new(true));
    let presented = Arc::new(AtomicUsize::new(0));
    let seen = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let a = approve.clone();
    let p = presented.clone();
    let s = seen.clone();
    let host = TurnHost::new_with(move |owner: usize, units: &[u16], live: Live| {
        p.fetch_add(1, Ordering::SeqCst);
        assert_eq!(owner, 42);
        assert!(live());
        s.lock().unwrap().push(String::from_utf16(units).unwrap());
        if a.load(Ordering::SeqCst) {
            Some(units.to_vec())
        } else {
            None
        }
    });
    let instance = Arc::new(
        host.attach("main", "main", 42, || session.clone())
            .unwrap(),
    );
    let connections = Arc::new(AtomicUsize::new(0));
    let posts = Arc::new(AtomicUsize::new(0));
    let draft = |text: &str| {
        let version = instance.turn_version().unwrap();
        super::super::Draft {
            key_ref: profile.key_ref.clone(),
            text: text.into(),
            expected_version: Some(version),
        }
    };

    // Round 1: real confirmation document -> same Turn request -> actual loopback TLS bytes.
    let text1 = "第一轮问题";
    let ticket1 = instance.prepare_versioned(draft(text1)).unwrap();
    let server = {
        let listener = listener.try_clone().unwrap();
        let cfg = server_cfg.clone();
        let c = connections.clone();
        let p = posts.clone();
        let expected = text1.to_string();
        let reply = cfg_explicit_root_reply("round1-ok");
        std::thread::spawn(move || cfg_explicit_root_receive(listener, cfg, expected, reply, c, p))
    };
    let review_inst = instance.clone();
    let root = root_der.clone();
    let reply = std::thread::spawn(move || review_inst.review_reply_with_root(&ticket1, &root))
        .join()
        .unwrap()
        .unwrap();
    server.join().unwrap();
    assert_eq!(reply.answer, "round1-ok");
    assert_eq!((connections.load(Ordering::SeqCst), posts.load(Ordering::SeqCst)), (1, 1));

    // Round 2 cancellation: presenter rejects before any POST/connection.
    let text2 = "第二轮正文";
    approve.store(false, Ordering::SeqCst);
    let ticket2 = instance.prepare_versioned(draft(text2)).unwrap();
    let review_inst = instance.clone();
    let root = root_der.clone();
    let cancelled = std::thread::spawn(move || review_inst.review_reply_with_root(&ticket2, &root))
        .join()
        .unwrap();
    assert_eq!(cancelled, Err(CANCELLED));
    assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    assert_eq!((connections.load(Ordering::SeqCst), posts.load(Ordering::SeqCst)), (1, 1));

    // Fresh round-2 ticket sends once, exact bytes.
    approve.store(true, Ordering::SeqCst);
    let ticket2b = instance.prepare_versioned(draft(text2)).unwrap();
    let server = {
        let listener = listener.try_clone().unwrap();
        let cfg = server_cfg.clone();
        let c = connections.clone();
        let p = posts.clone();
        let expected = text2.to_string();
        let reply = cfg_explicit_root_reply("round2-ok");
        std::thread::spawn(move || cfg_explicit_root_receive(listener, cfg, expected, reply, c, p))
    };
    let review_inst = instance.clone();
    let root = root_der.clone();
    let reply = std::thread::spawn(move || review_inst.review_reply_with_root(&ticket2b, &root))
        .join()
        .unwrap()
        .unwrap();
    server.join().unwrap();
    assert_eq!(reply.answer, "round2-ok");
    assert_eq!((connections.load(Ordering::SeqCst), posts.load(Ordering::SeqCst)), (2, 2));

    // Edit invalidation: old prepared ticket becomes STALE, fresh ticket sends only edited text.
    let old_text = "改稿前";
    let new_text = "改稿后";
    let old_ticket = instance.prepare_versioned(draft(old_text)).unwrap();
    let new_ticket = instance.prepare_versioned(draft(new_text)).unwrap();
    let review_inst = instance.clone();
    let root = root_der.clone();
    let stale = std::thread::spawn(move || review_inst.review_reply_with_root(&old_ticket, &root))
        .join()
        .unwrap();
    assert_eq!(stale, Err(STALE));
    assert_eq!((connections.load(Ordering::SeqCst), posts.load(Ordering::SeqCst)), (2, 2));
    let server = {
        let listener = listener.try_clone().unwrap();
        let cfg = server_cfg.clone();
        let c = connections.clone();
        let p = posts.clone();
        let expected = new_text.to_string();
        let reply = cfg_explicit_root_reply("edit-ok");
        std::thread::spawn(move || cfg_explicit_root_receive(listener, cfg, expected, reply, c, p))
    };
    let review_inst = instance.clone();
    let root = root_der.clone();
    let reply = std::thread::spawn(move || review_inst.review_reply_with_root(&new_ticket, &root))
        .join()
        .unwrap()
        .unwrap();
    server.join().unwrap();
    assert_eq!(reply.answer, "edit-ok");
    assert_eq!((connections.load(Ordering::SeqCst), posts.load(Ordering::SeqCst)), (3, 3));
    assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    assert_eq!(presented.load(Ordering::SeqCst), 4);
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 4);
    assert!(seen[0].contains(text1));
    assert!(seen[1].contains(text2));
    assert!(seen[2].contains(text2));
    assert!(seen[3].contains(new_text));
    assert!(!seen.iter().any(|text| text.contains(old_text)));
}

#[test]
fn late_handed_finish_preserves_new_confirmation_or_completed_decline() {
    use std::sync::mpsc::channel;
    const LIMIT: Duration = Duration::from_secs(5);
    for approve_b in [true, false] {
        let (_dir, session, profile) = lifecycle_session();
        let (waiting_tx, waiting_rx) = channel();
        let (resume_tx, resume_rx) = channel();
        let (shown_tx, shown_rx) = channel();
        let (accept_tx, accept_rx) = channel();
        let accept_rx = Mutex::new(accept_rx);
        let questions = AtomicUsize::new(0);
        let posts = Mutex::new(Vec::new());
        let host = TurnHost::new_with(|_: usize, doc: &[u16], live: Live| {
            assert!(live());
            match questions.fetch_add(1, Ordering::SeqCst) {
                0 => Some(doc.to_vec()),
                1 if approve_b => {
                    shown_tx.send(()).unwrap();
                    accept_rx.lock().unwrap().recv_timeout(LIMIT).unwrap();
                    assert!(live(), "late A finish must leave B live");
                    Some(doc.to_vec())
                }
                1 => None,
                _ => panic!("unexpected confirmation"),
            }
        });
        let instance = host.attach("main", "main", 42, || session.clone()).unwrap();
        let prepare = |text: &str| {
            let version = instance.turn_version().unwrap();
            let mut draft = versioned_draft(&profile, Some(&version));
            draft.text = text.to_owned();
            instance.prepare_versioned(draft).unwrap()
        };
        let record = |body: &[u8]| {
            let wire: Value = serde_json::from_slice(body).unwrap();
            posts.lock().unwrap().push(wire["messages"].clone());
        };
        let a = prepare("first A");
        std::thread::scope(|scope| {
            let old = scope.spawn(|| instance.review_with(&a, |_, _, body| {
                record(body);
                Ok(move || {
                    // The handoff guard has been released before this wait.
                    waiting_tx.send(()).unwrap();
                    resume_rx.recv_timeout(LIMIT).unwrap();
                    Ok((200, answer("late A").into_bytes()))
                })
            }));
            waiting_rx.recv_timeout(LIMIT).unwrap();
            assert_eq!(instance.cancel(&a), Ok(true));
            let b = prepare("edited B");
            assert_ne!(a, b);
            let current = &instance;
            let ticket = b.clone();
            let new = scope.spawn(move || current.review_with(&ticket, |_, _, body| {
                record(body);
                Ok(|| Ok((200, answer("only B").into_bytes())))
            }));
            let pending = if approve_b {
                shown_rx.recv_timeout(LIMIT).unwrap();
                Some(new)
            } else {
                assert_eq!(new.join().unwrap(), Err(CANCELLED));
                None
            };
            assert_eq!(posts.lock().unwrap().len(), 1);
            let before = instance.turn_version().unwrap();
            resume_tx.send(()).unwrap();
            assert_eq!(old.join().unwrap(), Err("byok_after_handoff"));
            assert_eq!(instance.turn_version().unwrap(), before);
            if let Some(review) = pending {
                accept_tx.send(()).unwrap();
                assert_eq!(review.join().unwrap(), Ok("only B".into()));
            }
            for id in [&a, &b] {
                assert_eq!(instance.review_with(id, never), Err(STALE));
                assert_eq!(instance.cancel(id), Err(STALE));
            }
        });
        let mut expected = vec![json!([{"role":"user","content":"first A"}])];
        if approve_b {
            expected.push(json!([{"role":"user","content":"edited B"}]));
        }
        assert_eq!(*posts.lock().unwrap(), expected);
        assert_eq!(questions.load(Ordering::SeqCst), 2);
    }
}

#[cfg(windows)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CfgExtraRead {
    Eof,
    TransportClosed,
    Timeout,
    ExtraData,
    OtherError,
}

#[cfg(windows)]
fn cfg_explicit_root_transport_closed(kind: std::io::ErrorKind) -> bool {
    use std::io::ErrorKind;
    matches!(
        kind,
        ErrorKind::UnexpectedEof
            | ErrorKind::ConnectionReset
            | ErrorKind::ConnectionAborted
            | ErrorKind::BrokenPipe
            | ErrorKind::NotConnected
    )
}

#[cfg(windows)]
fn cfg_explicit_root_probe_no_extra(
    tls: &mut rustls::StreamOwned<rustls::ServerConnection, std::net::TcpStream>,
    window: std::time::Duration,
) -> CfgExtraRead {
    use std::io::{ErrorKind, Read};
    if tls.sock.set_read_timeout(Some(window)).is_err() {
        return CfgExtraRead::OtherError;
    }
    let mut extra = [0u8; 1];
    match tls.read(&mut extra) {
        Ok(0) => CfgExtraRead::Eof,
        Ok(_) => CfgExtraRead::ExtraData,
        Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
            CfgExtraRead::Timeout
        }
        Err(e) if cfg_explicit_root_transport_closed(e.kind()) => CfgExtraRead::TransportClosed,
        Err(_) => CfgExtraRead::OtherError,
    }
}

#[cfg(windows)]
fn cfg_explicit_root_receive_checked(
    listener: std::net::TcpListener,
    cfg: Arc<rustls::ServerConfig>,
    expected_text: String,
    reply: String,
    connections: Arc<AtomicUsize>,
    posts: Arc<AtomicUsize>,
    request_read: Option<std::sync::mpsc::SyncSender<()>>,
    release_response: Option<std::sync::mpsc::Receiver<()>>,
) -> std::result::Result<(), &'static str> {
    use std::io::{ErrorKind, Read, Write};
    use std::time::{Duration, Instant};
    let deadline = Instant::now() + Duration::from_secs(5);
    let (socket, peer) = loop {
        match listener.accept() {
            Ok(pair) => break pair,
            Err(e) if e.kind() == ErrorKind::WouldBlock && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(_) => return Err("expected one loopback connection within bound"),
        }
    };
    if !peer.ip().is_loopback() {
        return Err("accepted peer is not loopback");
    }
    connections.fetch_add(1, Ordering::SeqCst);
    socket.set_nonblocking(false).map_err(|_| "server socket nonblocking reset failed")?;
    socket.set_read_timeout(Some(Duration::from_secs(5))).map_err(|_| "server read timeout setup failed")?;
    socket.set_write_timeout(Some(Duration::from_secs(5))).map_err(|_| "server write timeout setup failed")?;
    let mut tls = rustls::StreamOwned::new(
        rustls::ServerConnection::new(cfg).map_err(|_| "server TLS config rejected")?,
        socket,
    );
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() >= 16384 {
            return Err("request headers exceed bounded length");
        }
        let mut byte = [0];
        tls.read_exact(&mut byte).map_err(|_| "request header read failed")?;
        head.push(byte[0]);
    }
    let mut lines = std::str::from_utf8(&head)
        .map_err(|_| "request headers are not UTF-8")?
        .lines();
    if lines.next() != Some("POST /team/%E7%94%B2/v1/chat/completions HTTP/1.1") {
        return Err("unexpected request line");
    }
    let fields: Vec<_> = lines
        .filter(|line| !line.is_empty())
        .map(|line| line.split_once(':').ok_or("malformed request header"))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let header = |name: &str| {
        let mut matches = fields.iter().filter(|(key, _)| key.eq_ignore_ascii_case(name));
        let value = matches.next().ok_or("missing request header")?.1.trim();
        if matches.next().is_some() {
            return Err("duplicate request header");
        }
        Ok(value)
    };
    let authority = listener.local_addr().map_err(|_| "server local address unavailable")?.to_string();
    if header("host")? != authority.as_str() {
        return Err("request Host does not match loopback listener");
    }
    let auth = format!("Bearer {KEY}");
    if header("authorization")? != auth.as_str() {
        return Err("request Authorization mismatch");
    }
    if header("content-type")? != "application/json" {
        return Err("request Content-Type mismatch");
    }
    if fields.iter().any(|(key, _)| key.eq_ignore_ascii_case("transfer-encoding")) {
        return Err("unexpected Transfer-Encoding");
    }
    let size = header("content-length")?.parse::<usize>().map_err(|_| "invalid Content-Length")?;
    if size == 0 || size > 4096 {
        return Err("Content-Length outside bounded body size");
    }
    let mut bytes = vec![0; size];
    tls.read_exact(&mut bytes).map_err(|_| "request body read failed")?;
    posts.fetch_add(1, Ordering::SeqCst);
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| "request body is not JSON")?;
    let expected_body = serde_json::to_vec(&json!({
        "model": "Model-A",
        "stream": false,
        "messages": [{"role": "user", "content": expected_text}]
    }))
    .map_err(|_| "expected request JSON serialization failed")?;
    if bytes != expected_body {
        return Err("actual TLS received request bytes do not equal confirmed text JSON");
    }
    if value["messages"][0]["content"].as_str() != Some(expected_text.as_str()) {
        return Err("decoded request content mismatch");
    }
    // Probe before response: catches extra application data already buffered
    // with this request. Timeout means only that none was readable in 30 ms.
    let before_response = cfg_explicit_root_probe_no_extra(&mut tls, Duration::from_millis(30));
    if !matches!(before_response, CfgExtraRead::Eof | CfgExtraRead::TransportClosed | CfgExtraRead::Timeout) {
        return Err("extra application data or unexpected read error at the request boundary");
    }
    if let Some(tx) = request_read {
        tx.send(()).map_err(|_| "request-read observer unavailable")?;
    }
    if let Some(rx) = release_response {
        rx.recv_timeout(Duration::from_secs(5)).map_err(|_| "bounded late-response release timed out")?;
    }
    let response = format!(
        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
        reply.len(),
        reply
    );
    let write_result = tls.write_all(response.as_bytes());
    let flush_result = tls.flush();
    let write_ok = match &write_result {
        Ok(_) => true,
        Err(e) => cfg_explicit_root_transport_closed(e.kind()),
    };
    let flush_ok = match &flush_result {
        Ok(_) => true,
        Err(e) => cfg_explicit_root_transport_closed(e.kind()),
    };
    if !write_ok || !flush_ok {
        return Err("TLS response write or flush failed with an unexpected error");
    }
    let after_response = cfg_explicit_root_probe_no_extra(&mut tls, Duration::from_millis(150));
    match after_response {
        CfgExtraRead::Eof | CfgExtraRead::TransportClosed | CfgExtraRead::Timeout => Ok(()),
        CfgExtraRead::ExtraData => Err("extra application data observed after response within bounded window"),
        CfgExtraRead::OtherError => Err("other TLS read error after response"),
    }
}

#[cfg(windows)]
fn cfg_explicit_root_quiet_window(
    listener: &std::net::TcpListener,
    connections: &Arc<AtomicUsize>,
    action: impl FnOnce(),
) -> std::result::Result<(), &'static str> {
    use std::io::ErrorKind;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};
    const WINDOW: Duration = Duration::from_millis(150);
    let observer_listener = listener.try_clone().map_err(|_| "quiet-window listener clone failed")?;
    observer_listener.set_nonblocking(true).map_err(|_| "quiet-window observer nonblocking setup failed")?;
    let observed = connections.clone();
    let (ready_tx, ready_rx) = mpsc::sync_channel::<()>(1);
    let (stop_tx, stop_rx) = mpsc::sync_channel::<()>(1);
    let (done_tx, done_rx) = mpsc::channel::<std::result::Result<(), &'static str>>();
    let _observer = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(3);
        let _ = ready_tx.send(());
        let result = loop {
            match stop_rx.try_recv() {
                Ok(()) => {
                    break match observer_listener.accept() {
                        Ok(_) => {
                            observed.fetch_add(1, Ordering::SeqCst);
                            Err("unexpected loopback connection during quiet window")
                        }
                        Err(e) if e.kind() == ErrorKind::WouldBlock => Ok(()),
                        Err(_) => Err("quiet-window accept failed"),
                    };
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => break Err("quiet-window stop channel closed"),
            }
            match observer_listener.accept() {
                Ok(_) => {
                    observed.fetch_add(1, Ordering::SeqCst);
                    break Err("unexpected loopback connection during quiet window");
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    if Instant::now() >= deadline {
                        break Err("quiet-window deadline exceeded before stop");
                    }
                    std::thread::yield_now();
                }
                Err(_) => break Err("quiet-window accept failed"),
            }
        };
        let _ = done_tx.send(result);
    });
    if ready_rx.recv_timeout(Duration::from_secs(2)).is_err() {
        return Err("quiet-window observer not ready");
    }
    action();
    std::thread::sleep(WINDOW);
    let stop_sent = stop_tx.send(()).is_ok();
    let completion = done_rx.recv_timeout(Duration::from_secs(2));
    match completion {
        Ok(Err(observer_error)) => Err(observer_error),
        Ok(Ok(())) if stop_sent => Ok(()),
        Ok(Ok(())) => Err("quiet-window observer stopped before explicit stop"),
        Err(mpsc::RecvTimeoutError::Timeout) if stop_sent => {
            Err("quiet-window observer did not acknowledge stop")
        }
        Err(mpsc::RecvTimeoutError::Disconnected) if stop_sent => {
            Err("quiet-window observer completion channel closed")
        }
        Err(_) => Err("quiet-window observer stopped before explicit stop"),
    }
}

#[test]
fn nul_reply_is_rejected_after_handoff_and_later_turns_still_work() {
    let (_dir, session, profile) = lifecycle_session();
    let mut current = None;
    let main = Main::attach(&mut current, "main", "main", 42, || session.clone()).unwrap();
    let host = HostTurns::new(main.clone(), approve_units);
    let owner = main.owner.clone();

    host.stage(&owner, turn_draft(&profile), "a-ok".into()).unwrap();
    assert_eq!(
        host.review_with(&owner, "a-ok", |_, _, _| Ok(|| Ok((200, answer("A-ok").into_bytes())))),
        Ok("A-ok".into())
    );

    host.stage(&owner, turn_draft(&profile), "b-nul".into()).unwrap();
    let raw = answer_with_finish("B前\u{0}B后", json!("length"));
    assert!(raw.contains("\\u0000"));
    assert_eq!(
        host.review_with(&owner, "b-nul", move |_, _, _| Ok(move || Ok((200, raw.into_bytes())))),
        Err("byok_after_handoff")
    );
    assert_eq!(host.cancel(&owner, "b-nul"), Err(STALE));

    host.stage(&owner, turn_draft(&profile), "c-ok".into()).unwrap();
    assert_eq!(
        host.review_with(&owner, "c-ok", |_, _, _| Ok(|| Ok((200, answer("C-ok").into_bytes())))),
        Ok("C-ok".into())
    );
}

#[cfg(windows)]
#[test]
#[ignore = "requires supervised isolated Windows loopback singleton with --include-ignored"]
fn cfg_explicit_root_post_handoff_cancel_late_same_text_fresh_ticket_and_bounded_quiet() {
    // Bounds and scope: channel waits are <= 5 s; listener quiet windows are 150 ms
    // with a 3 s observer deadline and 2 s acknowledgement; TLS socket timeouts are 5 s;
    // extra-application-data probes are 30 ms before and 150 ms after response. No
    // blocking join is used on server, review, cancel, or observer threads. A failed
    // bound leaves detached threads whose socket operations remain time-bounded; the
    // test itself still needs an external process timeout (for example a 60 s local
    // wrapper). The CI Windows job timeout-minutes: 40 is job-level only, not per-test.
    // Assertions cover only: one Content-Length-bounded request per expected connection,
    // no extra application byte readable during the bounded probes, and no extra
    // listener accept during the 150 ms quiet windows. EOF/transport-close and timeout
    // mean no extra data was observed in that window, not absence outside it or at
    // kernel dial/queue level.
    use std::sync::mpsc;
    use std::time::Duration;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let (root_der, server_cfg) = cfg_explicit_root_identity();
    let server_cfg = Arc::new(server_cfg);
    let dir = tempfile::tempdir().unwrap();
    let gate = Gate::new(dir.path(), "SyntheticOnly/cfg-explicit-root-post-handoff").unwrap();
    let store = MemorySecrets::default();
    let save_req = Save {
        base_url: format!("https://{addr}/team/甲/v1/"),
        model: "Model-A".into(),
        api_key: KEY.into(),
        previous_ref: None,
    };
    let profile = gate.run(|| save(&store, save_req, "a".repeat(43))).unwrap();
    let session = Arc::new(Session {
        gate,
        store,
        generation: watch::channel(0).0,
    });
    let presented = Arc::new(AtomicUsize::new(0));
    let seen = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let p = presented.clone();
    let s = seen.clone();
    let host = TurnHost::new_with(move |owner: usize, units: &[u16], live: Live| {
        p.fetch_add(1, Ordering::SeqCst);
        assert_eq!(owner, 42);
        assert!(live());
        s.lock().unwrap().push(String::from_utf16(units).unwrap());
        Some(units.to_vec())
    });
    let instance = Arc::new(
        host.attach("main", "main", 42, || session.clone()).unwrap(),
    );
    let connections = Arc::new(AtomicUsize::new(0));
    let posts = Arc::new(AtomicUsize::new(0));
    let draft = |text: &str| {
        let version = instance.turn_version().unwrap();
        super::super::Draft {
            key_ref: profile.key_ref.clone(),
            text: text.into(),
            expected_version: Some(version),
        }
    };
    let text = "同一请求迟到后新票只发一次";
    let ticket1 = instance.prepare_versioned(draft(text)).unwrap();
    let (request_read_tx, request_read_rx) = mpsc::sync_channel::<()>(1);
    let (release_tx, release_rx) = mpsc::sync_channel::<()>(1);
    let (server1_tx, server1_rx) = mpsc::channel::<std::result::Result<(), &'static str>>();
    let _server1 = {
        let listener = listener.try_clone().unwrap();
        let cfg = server_cfg.clone();
        let c = connections.clone();
        let p = posts.clone();
        std::thread::spawn(move || {
            let outcome = cfg_explicit_root_receive_checked(
                listener,
                cfg,
                text.to_string(),
                cfg_explicit_root_reply("late-first-response-must-not-surface"),
                c,
                p,
                Some(request_read_tx),
                Some(release_rx),
            );
            let _ = server1_tx.send(outcome);
        })
    };
    let (review1_tx, review1_rx) = mpsc::channel::<std::result::Result<TurnReply, &'static str>>();
    let _review1 = {
        let review_inst = instance.clone();
        let root = root_der.clone();
        let ticket = ticket1.clone();
        std::thread::spawn(move || {
            let outcome = review_inst.review_reply_with_root(&ticket, &root);
            let _ = review1_tx.send(outcome);
        })
    };
    request_read_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("first TLS POST was not received within bound");
    assert_eq!((connections.load(Ordering::SeqCst), posts.load(Ordering::SeqCst)), (1, 1));
    let cancel_inst = instance.clone();
    let cancel_ticket = ticket1.clone();
    let quiet = cfg_explicit_root_quiet_window(&listener, &connections, move || {
        let (cancel_tx, cancel_rx) = mpsc::channel::<std::result::Result<bool, &'static str>>();
        let _cancel_worker = std::thread::spawn(move || {
            let outcome = cancel_inst.cancel(&cancel_ticket);
            let _ = cancel_tx.send(outcome);
        });
        let cancelled = cancel_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("post-handoff cancel did not return within bound");
        assert_eq!(cancelled, Ok(true));
        release_tx.send(()).expect("first server exited before late response release");
        let server_outcome = server1_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("first server did not return within bound");
        assert_eq!(server_outcome, Ok(()), "first connection must have one complete request boundary and no extra application data in bounded probes");
        let late = review1_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("first review did not return within bound");
        assert_eq!(late, Err("byok_after_handoff"));
    });
    assert_eq!(quiet, Ok(()));
    assert_eq!((connections.load(Ordering::SeqCst), posts.load(Ordering::SeqCst)), (1, 1));
    assert_eq!(instance.review_reply_with_root(&ticket1, &root_der), Err(STALE));
    assert_eq!(instance.cancel(&ticket1), Err(STALE));

    // Fresh ticket for the same request text: exactly one new exact POST.
    let ticket2 = instance.prepare_versioned(draft(text)).unwrap();
    assert_ne!(ticket1, ticket2, "fresh ticket identifier must differ from the cancelled old ticket");
    let (server2_tx, server2_rx) = mpsc::channel::<std::result::Result<(), &'static str>>();
    let _server2 = {
        let listener = listener.try_clone().unwrap();
        let cfg = server_cfg.clone();
        let c = connections.clone();
        let p = posts.clone();
        std::thread::spawn(move || {
            let outcome = cfg_explicit_root_receive_checked(
                listener,
                cfg,
                text.to_string(),
                cfg_explicit_root_reply("same-text-ok"),
                c,
                p,
                None,
                None,
            );
            let _ = server2_tx.send(outcome);
        })
    };
    let (review2_tx, review2_rx) = mpsc::channel::<std::result::Result<TurnReply, &'static str>>();
    let _review2 = {
        let review_inst = instance.clone();
        let root = root_der.clone();
        let ticket = ticket2.clone();
        std::thread::spawn(move || {
            let outcome = review_inst.review_reply_with_root(&ticket, &root);
            let _ = review2_tx.send(outcome);
        })
    };
    let reply = review2_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("second review did not return within bound")
        .expect("second review failed unexpectedly");
    let server2_outcome = server2_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("second server did not return within bound");
    assert_eq!(server2_outcome, Ok(()), "fresh connection must have one complete request boundary and no extra application data in bounded probes");
    assert_eq!(reply.answer, "same-text-ok");
    assert_eq!((connections.load(Ordering::SeqCst), posts.load(Ordering::SeqCst)), (2, 2));
    assert_eq!(presented.load(Ordering::SeqCst), 2);
    let seen_texts = seen.lock().unwrap().clone();
    assert_eq!(seen_texts.len(), 2);
    assert!(seen_texts.iter().all(|value| value.contains(text)));
    assert_eq!(instance.review_reply_with_root(&ticket1, &root_der), Err(STALE));
    assert_eq!(instance.cancel(&ticket1), Err(STALE));

    // Bounded same-listener observation after the fresh-ticket response: no extra accept/POST.
    let quiet_after_fresh = cfg_explicit_root_quiet_window(&listener, &connections, || {});
    assert_eq!(quiet_after_fresh, Ok(()));
    assert_eq!((connections.load(Ordering::SeqCst), posts.load(Ordering::SeqCst)), (2, 2));
    assert_eq!(instance.review_reply_with_root(&ticket2, &root_der), Err(STALE));
    assert_eq!(instance.cancel(&ticket2), Err(STALE));
    assert_eq!(presented.load(Ordering::SeqCst), 2);
    assert_ne!(ticket1, ticket2, "old and fresh ticket identifiers remain distinct");
}
