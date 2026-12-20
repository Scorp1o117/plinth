use super::super::gate::Gate;
use super::super::{remove, save, KeyRef, Save, INVALID};
use super::*;
use plinth_runtime::secrets::MemorySecrets;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};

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
