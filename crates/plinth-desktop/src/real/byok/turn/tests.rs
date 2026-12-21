use super::super::gate::Gate;
use super::super::{remove, save, KeyRef, Save, INVALID};
use super::*;
use plinth_runtime::secrets::MemorySecrets;
use std::io::{Read, Write};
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
