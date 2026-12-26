//! Opt in only in a network-isolated sandbox. PLINTH_BYOK_TEST_TLS_DIR must
//! contain disposable ca.pem, leaf.pem and leaf.key for IP SAN 127.0.0.1.
use super::super::super::{gate::Gate, remove, save, Draft, KeyRef, Save, STALE};
use super::super::{presenter, Bridge, HostTurns, Live, Main, Session, TurnReply, FinishReason, CANCELLED};
use plinth_runtime::secrets::MemorySecrets;
use rustls::pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer};
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const KEY: &str = "synthetic-byok-loopback-only";
const MODEL: &str = "模型/甲-\"A\"";
const TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Default)]
struct Counts {
    connections: AtomicUsize,
    posts: AtomicUsize,
}

fn no_connections(listener: &TcpListener) {
    assert_eq!(listener.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
}

fn accept_one(listener: &TcpListener) -> TcpStream {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        match listener.accept() {
            Ok((tcp, peer)) => {
                assert!(peer.ip().is_loopback());
                return tcp;
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(e) => panic!("expected one loopback connection: {:?}", e.kind()),
        }
    }
}

fn receive_one_request(
    listener: &TcpListener,
    cfg: Arc<rustls::ServerConfig>,
    original: &str,
    min_body: usize,
    counts: &Counts,
) -> (rustls::StreamOwned<rustls::ServerConnection, TcpStream>, usize) {
    let tcp = accept_one(listener);
    counts.connections.fetch_add(1, Ordering::SeqCst);
    tcp.set_nonblocking(false).unwrap();
    tcp.set_read_timeout(Some(TIMEOUT)).unwrap();
    tcp.set_write_timeout(Some(TIMEOUT)).unwrap();
    let mut tls = rustls::StreamOwned::new(rustls::ServerConnection::new(cfg).unwrap(), tcp);
    // Frame in bytes. A TLS record can end inside a UTF-8 scalar.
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
        .filter(|s| !s.is_empty())
        .map(|s| s.split_once(':').unwrap())
        .collect();
    let header = |name: &str| {
        let mut matches = fields.iter().filter(|(k, _)| k.eq_ignore_ascii_case(name));
        let value = matches.next().unwrap().1.trim();
        assert!(matches.next().is_none());
        value
    };
    assert_eq!(header("host"), listener.local_addr().unwrap().to_string());
    assert!(header("authorization") == format!("Bearer {KEY}"));
    assert_eq!(header("content-type"), "application/json");
    assert!(!fields.iter().any(|(k, _)| k.eq_ignore_ascii_case("transfer-encoding")));
    let size = header("content-length").parse::<usize>().unwrap();
    assert!((min_body..=1024 * 1024).contains(&size));
    let mut bytes = vec![0; size];
    tls.read_exact(&mut bytes).unwrap();
    counts.posts.fetch_add(1, Ordering::SeqCst);
    let request: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert!(
        request
            == serde_json::json!({
                "model": MODEL, "stream": false,
                "messages": [{"role":"user", "content":original}]
            }),
        "unexpected request body"
    );
    let expected_body = serde_json::to_vec(&serde_json::json!({
        "model": MODEL, "stream": false,
        "messages": [{"role":"user", "content": original}]
    }))
    .unwrap();
    assert_eq!(bytes, expected_body, "serialized request body bytes must match confirmed summary");
    let content = request["messages"][0]["content"].as_str().unwrap();
    assert!(
        content.as_bytes() == original.as_bytes(),
        "user content UTF-8 bytes must match the confirmed summary"
    );
    (tls, size)
}

fn receive_one_counted(
    listener: &TcpListener,
    cfg: Arc<rustls::ServerConfig>,
    original: &str,
    status: &str,
    reply: &str,
    counts: &Counts,
) -> usize {
    let (mut tls, size) = receive_one_request(listener, cfg, original, 65536, counts);
    let _ = write!(
        tls,
        "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{reply}",
        reply.len()
    );
    let _ = tls.flush();
    if status == "200 OK" {
        // No second request on this connection, including pipelined bytes.
        assert!(match tls.read(&mut [0]) {
            Ok(n) => n == 0,
            Err(e) => matches!(e.kind(), ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset),
        });
    }
    size
}

fn receive_one_body_then_disconnect(
    listener: &TcpListener,
    cfg: Arc<rustls::ServerConfig>,
    original: &str,
    counts: &Counts,
) -> usize {
    let (tls, size) = receive_one_request(listener, cfg, original, 65536, counts);
    // Deliberately write no HTTP response: dropping the TLS/TCP stream disconnects the peer
    // after the full edited request body has been read and verified.
    drop(tls);
    size
}

fn receive_one_truncated_200(
    listener: &TcpListener,
    cfg: Arc<rustls::ServerConfig>,
    original: &str,
    counts: &Counts,
) -> usize {
    let (mut tls, size) = receive_one_request(listener, cfg, original, 65536, counts);
    // Send HTTP 200 with a Content-Length larger than the complete, valid JSON body actually sent,
    // then close the TLS/TCP stream without the missing bytes. If the client ignored the short
    // Content-Length it would parse a valid answer and could display success; it must instead classify
    // the response as an uncertain post-handoff failure.
    let full_body = r#"{"choices":[{"message":{"role":"assistant","content":"truncated-200-must-not-succeed"}}]}"#;
    let parsed: serde_json::Value = serde_json::from_str(full_body).expect("full response body must be valid JSON");
    assert_eq!(
        parsed,
        serde_json::json!({"choices":[{"message":{"role":"assistant","content":"truncated-200-must-not-succeed"}}]})
    );
    let declared = full_body.len() + 17;
    assert!(full_body.len() < declared, "actual body must be shorter than declared Content-Length");
    let response = format!(
        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {declared}\r\n\r\n{full_body}"
    );
    assert!(response.starts_with("HTTP/1.1 200 OK\r\n"));
    assert!(response.ends_with(full_body));
    tls.write_all(response.as_bytes()).expect("truncated HTTP 200 response must be written completely");
    tls.flush().expect("truncated HTTP 200 response must flush before disconnect");
    drop(tls);
    size
}


fn receive_one_counted_checked(
    listener: &TcpListener,
    cfg: Arc<rustls::ServerConfig>,
    original: &str,
    min_body: usize,
    reply: &str,
    counts: &Counts,
) -> usize {
    let _: serde_json::Value =
        serde_json::from_str(reply).expect("synthetic 200 reply must be valid JSON");
    let (mut tls, size) = receive_one_request(listener, cfg, original, min_body, counts);
    let response = format!(
        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{reply}",
        reply.len()
    );
    assert!(response.starts_with("HTTP/1.1 200 OK\r\n"));
    assert!(response.ends_with(reply));
    tls.write_all(response.as_bytes())
        .expect("synthetic 200 response must be written completely");
    tls.flush()
        .expect("synthetic 200 response must flush before waiting for EOF");
    // No second request on this attempt's connection, including pipelined bytes.
    assert!(match tls.read(&mut [0]) {
        Ok(n) => n == 0,
        Err(e) => matches!(e.kind(), ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset),
    });
    size
}

fn receive_one(listener: &TcpListener, cfg: Arc<rustls::ServerConfig>, original: &str) {
    let counts = Counts::default();
    let size = receive_one_counted(
        listener,
        cfg,
        original,
        "200 OK",
        r#"{"choices":[{"message":{"role":"assistant","content":"received"}}]}"#,
        &counts,
    );
    assert_eq!(counts.connections.load(Ordering::SeqCst), 1);
    assert_eq!(counts.posts.load(Ordering::SeqCst), 1);
    eprintln!("verified one private TLS POST, {size} body bytes, exact target, model and sole user message");
}

#[test]
#[ignore = "requires isolated loopback and a disposable test CA"]
fn confirmed_document_reaches_private_tls_once() {
    let dir = std::path::PathBuf::from(std::env::var_os("PLINTH_BYOK_TEST_TLS_DIR").unwrap());
    let ca = reqwest::Certificate::from_pem(&std::fs::read(dir.join("ca.pem")).unwrap()).unwrap();
    let leaf = CertificateDer::from_pem_file(dir.join("leaf.pem")).unwrap();
    let key = PrivateKeyDer::from_pem_file(dir.join("leaf.key")).unwrap();
    // Only this test client trusts the fixture. Keep hostname verification.
    let client = super::builder().tls_certs_only([ca]).timeout(TIMEOUT).build().unwrap();
    let provider = rustls::crypto::CryptoProvider::get_default().unwrap().clone();
    let cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![leaf], key)
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let session = Session {
        gate: Gate::new(temp.path(), "SyntheticOnly/confirmed-tls").unwrap(),
        store: MemorySecrets::default(),
        generation: tokio::sync::watch::channel(0).0,
    };
    let bridge = Bridge {
        session: &session,
        slot: Mutex::default(),
    };
    let req = Save {
        base_url: format!("https://{addr}/team/甲/v1/"),
        model: MODEL.into(),
        api_key: KEY.into(),
        previous_ref: None,
    };
    let profile = session.locked(|v| save(v, req, "q".repeat(43))).unwrap();
    let long = "中文😼".repeat(12000);
    let text = format!("  首行\r\n\n\"引用\"\\n\n{long}末尾甲  \n");
    // Independent UTF-16 expectation, not a copy of the host document.
    let expected: Vec<u16> = format!(
        "POST https://{addr}/team/%E7%94%B2/v1/chat/completions\r\n模型 / Model: \"模型/甲-\\\"A\\\"\"\r\n单条文本 / Only this text:\r\n  首行\\r\r\n\r\n\\\"引用\\\"\\\\n\r\n{long}末尾甲  \r\n\r\n--- 全文结束 / END ---"
    ).encode_utf16().collect();
    let take = |ticket: &str| {
        let draft = Draft {
            key_ref: profile.key_ref.clone(),
            text: text.clone(),
            expected_version: None,
        };
        let id = bridge.stage(draft, ticket.into()).unwrap();
        bridge.take(&id).unwrap()
    };
    let cancelled = take("cancel").dispatch_reply(client.clone(), |doc| {
        assert!(doc.units == expected);
        assert!(!bridge.cancel("cancel").unwrap());
        Some(expected.clone())
    });
    assert_eq!(cancelled, Err(CANCELLED));
    no_connections(&listener);

    let turn = take("once");
    std::thread::scope(|scope| {
        let server = scope.spawn(|| receive_one(&listener, Arc::new(cfg), &text));
        let reply = turn.dispatch_reply(client.clone(), |doc| {
            assert!(doc.units == expected);
            assert!(bridge.take("once").is_err());
            Some(expected.clone())
        });
        server.join().unwrap();
        assert_eq!(reply, Ok(TurnReply { answer: "received".into(), finish_reason: None }));
    });
    assert!(bridge.take("once").is_err());
    no_connections(&listener);
    let revoked = take("revoke").dispatch_reply(client, |doc| {
        assert!(doc.units == expected);
        session
            .locked(|v| {
                remove(
                    v,
                    KeyRef {
                        key_ref: profile.key_ref.clone(),
                    },
                )
            })
            .unwrap();
        Some(expected.clone())
    });
    assert_eq!(revoked, Err(STALE));
    no_connections(&listener);
    eprintln!("cancel and revocation before handoff: zero connections; ticket replay denied");
}

#[test]
fn host_confirmed_summary_reaches_private_tls_once_and_cancel_zero() {
    let (ca, cfg) = super::models::tickets::wire_tls::identity();
    let cfg = Arc::new(cfg);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let session = Arc::new(Session {
        gate: Gate::new(temp.path(), "SyntheticOnly/host-summary-tls").unwrap(),
        store: MemorySecrets::default(),
        generation: tokio::sync::watch::channel(0).0,
    });
    let req = Save {
        base_url: format!("https://{addr}/team/甲/v1/"),
        model: MODEL.into(),
        api_key: KEY.into(),
        previous_ref: None,
    };
    let profile = session.locked(|v| save(v, req, "q".repeat(43))).unwrap();
    // Synthetic local-summary text: multibyte CJK/non-BMP, blank lines, trailing spaces and a
    // marker; long enough to exercise the real request body size path.
    let filler = "多字节😼\n".repeat(5000);
    let summary = format!(
        "  本地摘要：首行中文😼\n第二行多字节甲乙😼  \n{filler}末尾空格  END-OF-SUMMARY-2098  "
    );
    let mut expected_text = format!(
        "POST https://{addr}/team/%E7%94%B2/v1/chat/completions\r\n模型 / Model: \"模型/甲-\\\"A\\\"\"\r\n单条文本 / Only this text:\r\n  本地摘要：首行中文😼\r\n第二行多字节甲乙😼  "
    );
    for _ in 0..5000 {
        expected_text.push_str("\r\n多字节😼");
    }
    expected_text.push_str("\r\n末尾空格  END-OF-SUMMARY-2098  \r\n--- 全文结束 / END ---");
    let expected_units: Arc<Vec<u16>> = Arc::new(expected_text.encode_utf16().collect());
    let mut current = None;
    let main = Main::attach(&mut current, "main", "main", 42, || session.clone()).unwrap();
    let owner = main.owner.clone();
    let mode = Arc::new(AtomicUsize::new(0));
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let expected_presenter = expected_units.clone();
    let mode_presenter = mode.clone();
    let seen_presenter = seen.clone();
    let host = HostTurns::new(main.clone(), move |owner: usize, units: &[u16], live: Live| {
        let expected = expected_presenter.clone();
        let mode = mode_presenter.load(Ordering::SeqCst);
        let seen = seen_presenter.clone();
        presenter::confirm_with(owner, units, live, move |owner, doc, live| {
            assert_eq!(owner, 42);
            assert!(live());
            assert!(
                doc.units.as_slice() == expected.as_slice(),
                "host confirmation snapshot must match the selected local summary exactly"
            );
            seen.lock().unwrap().push(String::from_utf16(&doc.units).unwrap());
            if mode == 0 { None } else { Some(doc.units.clone()) }
        })
    });
    let stage = |id: &str| {
        host.stage(
            &owner,
            Draft { key_ref: profile.key_ref.clone(), text: summary.clone(), expected_version: None },
            id.into(),
        ).unwrap();
    };

    // Cancel before confirmation: no ticket left, zero connections.
    stage("cancel-before");
    assert_eq!(host.cancel(&owner, "cancel-before"), Ok(false));
    assert_eq!(host.review(&owner, "cancel-before"), Err(STALE));
    no_connections(&listener);

    // Cancel in the native confirmation (exact snapshot shown; fake dialog returns None): zero connections.
    stage("cancel-dialog");
    mode.store(0, Ordering::SeqCst);
    super::NEXT_TURN_CA.with(|slot| slot.set(Some(ca.clone())));
    assert_eq!(host.review(&owner, "cancel-dialog"), Err(CANCELLED));
    no_connections(&listener);
    assert_eq!(seen.lock().unwrap().len(), 1, "dialog must show the selected summary before cancel");
    assert_eq!(seen.lock().unwrap()[0], expected_text);
    assert_eq!(host.cancel(&owner, "cancel-dialog"), Err(STALE));

    // Confirm once: production HostTurns::review + presenter adapter + real HTTPS client reach
    // the controlled loopback TLS receiver exactly once with the exact selected summary bytes.
    stage("confirm-once");
    mode.store(1, Ordering::SeqCst);
    super::NEXT_TURN_CA.with(|slot| slot.set(Some(ca)));
    let result = std::thread::scope(|scope| {
        let server_cfg = cfg.clone();
        let server_listener = &listener;
        let original = summary.clone();
        let server = scope.spawn(move || receive_one(server_listener, server_cfg, &original));
        let reply = host.review(&owner, "confirm-once");
        server.join().unwrap();
        reply
    });
    assert_eq!(result, Ok("received".into()));
    assert_eq!(seen.lock().unwrap().len(), 2);
    assert_eq!(seen.lock().unwrap()[1], expected_text);
    assert!(host.review(&owner, "confirm-once").is_err());
    assert!(host.cancel(&owner, "confirm-once").is_err());
    no_connections(&listener);
    eprintln!(
        "host summary confirmation: one exact POST received, {} UTF-8 bytes; cancel paths zero connections",
        summary.len()
    );
}

fn edited_lf_unicode_summary() -> String {
    let filler = "编辑行😼\n".repeat(6000);
    format!("  编辑后摘要：首行中文😼\n第二行𠮷多字节  \n{filler}末尾空格  END-EDITED-LF-4101  ")
}

fn edited_lf_unicode_confirmation(addr: std::net::SocketAddr) -> Vec<u16> {
    let mut expected = format!(
        "POST https://{addr}/team/%E7%94%B2/v1/chat/completions\r\n模型 / Model: \"模型/甲-\\\"A\\\"\"\r\n单条文本 / Only this text:\r\n  编辑后摘要：首行中文😼\r\n第二行𠮷多字节  "
    );
    for _ in 0..6000 {
        expected.push_str("\r\n编辑行😼");
    }
    expected.push_str("\r\n末尾空格  END-EDITED-LF-4101  \r\n--- 全文结束 / END ---");
    expected.encode_utf16().collect()
}


fn reconfirmed_lf_unicode_summary() -> String {
    let filler = "重发行𠮷\n".repeat(6000);
    format!("  二次确认摘要：首行中文😼\n第二行𠮷多字节 edited  \n{filler}末尾空格  END-EDITED-LF-RESEND-4202  ")
}

fn reconfirmed_lf_unicode_confirmation(addr: std::net::SocketAddr) -> Vec<u16> {
    let mut expected = format!(
        "POST https://{addr}/team/%E7%94%B2/v1/chat/completions\r\n模型 / Model: \"模型/甲-\\\"A\\\"\"\r\n单条文本 / Only this text:\r\n  二次确认摘要：首行中文😼\r\n第二行𠮷多字节 edited  "
    );
    for _ in 0..6000 {
        expected.push_str("\r\n重发行𠮷");
    }
    expected.push_str("\r\n末尾空格  END-EDITED-LF-RESEND-4202  \r\n--- 全文结束 / END ---");
    expected.encode_utf16().collect()
}

#[test]
fn edited_lf_unicode_summary_reaches_private_tls_body_once() {
    let (ca, cfg) = super::models::tickets::wire_tls::identity();
    let cfg = Arc::new(cfg);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let session = Arc::new(Session {
        gate: Gate::new(temp.path(), "SyntheticOnly/edited-summary-tls").unwrap(),
        store: MemorySecrets::default(),
        generation: tokio::sync::watch::channel(0).0,
    });
    let req = Save {
        base_url: format!("https://{addr}/team/甲/v1/"),
        model: MODEL.into(),
        api_key: KEY.into(),
        previous_ref: None,
    };
    let profile = session.locked(|v| save(v, req, "q".repeat(43))).unwrap();
    let edited = edited_lf_unicode_summary();
    assert!(!edited.contains('\r'), "edited text must use normalized LF only");
    assert!(edited.as_bytes().len() > 65536);
    assert_eq!(edited.matches('\n').count(), 6002);
    let expected_units = Arc::new(edited_lf_unicode_confirmation(addr));
    let mut current = None;
    let main = Main::attach(&mut current, "main", "main", 42, || session.clone()).unwrap();
    let owner = main.owner.clone();
    let presented = Arc::new(AtomicUsize::new(0));
    let expected_presenter = expected_units.clone();
    let presented_presenter = presented.clone();
    let host = HostTurns::new(main.clone(), move |owner: usize, units: &[u16], live: Live| {
        let expected = expected_presenter.clone();
        let presented = presented_presenter.clone();
        presenter::confirm_with(owner, units, live, move |owner, doc, live| {
            assert_eq!(owner, 42);
            assert!(live());
            assert_eq!(doc.units.as_slice(), expected.as_slice(), "confirmation snapshot must match edited LF/Unicode summary");
            presented.fetch_add(1, Ordering::SeqCst);
            Some(doc.units.clone())
        })
    });
    host.stage(
        &owner,
        Draft { key_ref: profile.key_ref.clone(), text: edited.clone(), expected_version: None },
        "edited-once".into(),
    ).unwrap();
    super::NEXT_TURN_CA.with(|slot| slot.set(Some(ca)));
    let result = std::thread::scope(|scope| {
        let server_cfg = cfg.clone();
        let server_listener = &listener;
        let original = edited.clone();
        let server = scope.spawn(move || receive_one(server_listener, server_cfg, &original));
        let reply = host.review(&owner, "edited-once");
        server.join().unwrap();
        reply
    });
    assert_eq!(result, Ok("received".into()));
    assert_eq!(presented.load(Ordering::SeqCst), 1);
    assert!(host.review(&owner, "edited-once").is_err());
    assert!(host.cancel(&owner, "edited-once").is_err());
    no_connections(&listener);
}

#[test]
fn edited_lf_unicode_body_read_then_eof_without_response_is_uncertain_once_and_never_retries() {
    let (ca, cfg) = super::models::tickets::wire_tls::identity();
    let cfg = Arc::new(cfg);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let session = Arc::new(Session {
        gate: Gate::new(temp.path(), "SyntheticOnly/edited-summary-tls-eof").unwrap(),
        store: MemorySecrets::default(),
        generation: tokio::sync::watch::channel(0).0,
    });
    let req = Save {
        base_url: format!("https://{addr}/team/甲/v1/"),
        model: MODEL.into(),
        api_key: KEY.into(),
        previous_ref: None,
    };
    let profile = session.locked(|v| save(v, req, "q".repeat(43))).unwrap();
    let edited = edited_lf_unicode_summary();
    assert!(!edited.contains('\r'), "edited text must use normalized LF only");
    assert!(edited.as_bytes().len() > 65536);
    assert_eq!(edited.matches('\n').count(), 6002);
    let expected_units = Arc::new(edited_lf_unicode_confirmation(addr));
    let mut current = None;
    let main = Main::attach(&mut current, "main", "main", 42, || session.clone()).unwrap();
    let owner = main.owner.clone();
    let presented = Arc::new(AtomicUsize::new(0));
    let expected_presenter = expected_units.clone();
    let presented_presenter = presented.clone();
    let host = HostTurns::new(main.clone(), move |owner: usize, units: &[u16], live: Live| {
        let expected = expected_presenter.clone();
        let presented = presented_presenter.clone();
        presenter::confirm_with(owner, units, live, move |owner, doc, live| {
            assert_eq!(owner, 42);
            assert!(live());
            assert_eq!(doc.units.as_slice(), expected.as_slice(), "confirmation snapshot must match edited LF/Unicode summary");
            presented.fetch_add(1, Ordering::SeqCst);
            Some(doc.units.clone())
        })
    });
    host.stage(
        &owner,
        Draft { key_ref: profile.key_ref.clone(), text: edited.clone(), expected_version: None },
        "edited-eof".into(),
    ).unwrap();
    super::NEXT_TURN_CA.with(|slot| slot.set(Some(ca)));
    let counts = Arc::new(Counts::default());
    let result = std::thread::scope(|scope| {
        let server_cfg = cfg.clone();
        let server_listener = &listener;
        let original = edited.clone();
        let server_counts = counts.clone();
        let server = scope.spawn(move || {
            let size = receive_one_body_then_disconnect(server_listener, server_cfg, &original, &server_counts);
            assert!(size > 65536);
        });
        let reply = host.review(&owner, "edited-eof");
        server.join().unwrap();
        reply
    });
    assert_eq!(result, Err("byok_after_handoff"));
    assert_eq!(presented.load(Ordering::SeqCst), 1);
    assert_eq!(counts.connections.load(Ordering::SeqCst), 1);
    assert_eq!(counts.posts.load(Ordering::SeqCst), 1);
    no_connections(&listener);
    // The failed ticket is consumed and cannot be replayed; no automatic retry occurs.
    assert!(host.review(&owner, "edited-eof").is_err());
    assert!(host.cancel(&owner, "edited-eof").is_err());
    no_connections(&listener);
    assert_eq!(counts.connections.load(Ordering::SeqCst), 1);
    assert_eq!(counts.posts.load(Ordering::SeqCst), 1);
    eprintln!("edited LF/Unicode request body fully read, then loopback TLS disconnected without HTTP response: one POST, uncertain outcome, old ticket denied, no retry");
}


#[test]
fn edited_lf_unicode_truncated_200_response_body_is_uncertain_once_and_never_reuses_ticket() {
    let (ca, cfg) = super::models::tickets::wire_tls::identity();
    let cfg = Arc::new(cfg);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let session = Arc::new(Session {
        gate: Gate::new(temp.path(), "SyntheticOnly/edited-summary-tls-truncated-200").unwrap(),
        store: MemorySecrets::default(),
        generation: tokio::sync::watch::channel(0).0,
    });
    let req = Save {
        base_url: format!("https://{addr}/team/甲/v1/"),
        model: MODEL.into(),
        api_key: KEY.into(),
        previous_ref: None,
    };
    let profile = session.locked(|v| save(v, req, "q".repeat(43))).unwrap();
    let edited = edited_lf_unicode_summary();
    assert!(!edited.contains('\r'), "edited text must use normalized LF only");
    assert!(edited.as_bytes().len() > 65536);
    assert_eq!(edited.matches('\n').count(), 6002);
    let expected_units = Arc::new(edited_lf_unicode_confirmation(addr));
    let mut current = None;
    let main = Main::attach(&mut current, "main", "main", 42, || session.clone()).unwrap();
    let owner = main.owner.clone();
    let presented = Arc::new(AtomicUsize::new(0));
    let expected_presenter = expected_units.clone();
    let presented_presenter = presented.clone();
    let host = HostTurns::new(main.clone(), move |owner: usize, units: &[u16], live: Live| {
        let expected = expected_presenter.clone();
        let presented = presented_presenter.clone();
        presenter::confirm_with(owner, units, live, move |owner, doc, live| {
            assert_eq!(owner, 42);
            assert!(live());
            assert_eq!(doc.units.as_slice(), expected.as_slice(), "confirmation snapshot must match edited LF/Unicode summary");
            presented.fetch_add(1, Ordering::SeqCst);
            Some(doc.units.clone())
        })
    });
    host.stage(
        &owner,
        Draft { key_ref: profile.key_ref.clone(), text: edited.clone(), expected_version: None },
        "edited-truncated-200".into(),
    ).unwrap();
    super::NEXT_TURN_CA.with(|slot| slot.set(Some(ca)));
    let counts = Arc::new(Counts::default());
    let result = std::thread::scope(|scope| {
        let server_cfg = cfg.clone();
        let server_listener = &listener;
        let original = edited.clone();
        let server_counts = counts.clone();
        let server = scope.spawn(move || {
            let size = receive_one_truncated_200(server_listener, server_cfg, &original, &server_counts);
            assert!(size > 65536);
        });
        let reply = host.review(&owner, "edited-truncated-200");
        server.join().unwrap();
        reply
    });
    // A truncated Content-Length must not become Ok(answer) or a success display; byok_after_handoff
    // is mapped to the uncertain chat.turn_discarded warning in the UI.
    assert_eq!(result, Err("byok_after_handoff"));
    assert_eq!(presented.load(Ordering::SeqCst), 1);
    assert_eq!(counts.connections.load(Ordering::SeqCst), 1);
    assert_eq!(counts.posts.load(Ordering::SeqCst), 1);
    no_connections(&listener);
    // The failed ticket is consumed and cannot be replayed; no automatic retry occurs.
    assert!(host.review(&owner, "edited-truncated-200").is_err());
    assert!(host.cancel(&owner, "edited-truncated-200").is_err());
    no_connections(&listener);
    assert_eq!(presented.load(Ordering::SeqCst), 1);
    assert_eq!(counts.connections.load(Ordering::SeqCst), 1);
    assert_eq!(counts.posts.load(Ordering::SeqCst), 1);
    eprintln!("edited LF/Unicode request body fully read, HTTP 200 Content-Length exceeded actual valid JSON body: uncertain result, one POST, old ticket denied, no retry");
}


#[test]
fn edited_lf_unicode_uncertain_first_then_reconfirmed_manual_resend_sends_only_new_body_once() {
    let (ca, cfg) = super::models::tickets::wire_tls::identity();
    let cfg = Arc::new(cfg);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let session = Arc::new(Session {
        gate: Gate::new(temp.path(), "SyntheticOnly/edited-summary-tls-manual-resend").unwrap(),
        store: MemorySecrets::default(),
        generation: tokio::sync::watch::channel(0).0,
    });
    let req = Save {
        base_url: format!("https://{addr}/team/甲/v1/"),
        model: MODEL.into(),
        api_key: KEY.into(),
        previous_ref: None,
    };
    let profile = session.locked(|v| save(v, req, "q".repeat(43))).unwrap();
    let first = edited_lf_unicode_summary();
    let edited = reconfirmed_lf_unicode_summary();
    assert!(!first.contains('\r'), "first text must use normalized LF only");
    assert!(!edited.contains('\r'), "edited text must use normalized LF only");
    assert_ne!(first, edited, "second attempt must carry a genuinely changed body");
    assert!(edited.as_bytes().len() > 65536);
    assert_eq!(edited.matches('\n').count(), 6002);
    assert_eq!(edited.matches("END-EDITED-LF-RESEND-4202").count(), 1);
    assert!(!edited.contains("END-EDITED-LF-4101"));
    let expected_first_units = Arc::new(edited_lf_unicode_confirmation(addr));
    let expected_second_units = Arc::new(reconfirmed_lf_unicode_confirmation(addr));
    let expected_first_display = String::from_utf16(expected_first_units.as_slice()).unwrap();
    let expected_second_display = String::from_utf16(expected_second_units.as_slice()).unwrap();
    assert_ne!(expected_first_display, expected_second_display);
    let mut current = None;
    let main = Main::attach(&mut current, "main", "main", 42, || session.clone()).unwrap();
    let owner = main.owner.clone();
    let presented = Arc::new(AtomicUsize::new(0));
    let confirmations = Arc::new(Mutex::new(Vec::<String>::new()));
    let events: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));
    let expected_first_presenter = expected_first_units.clone();
    let expected_second_presenter = expected_second_units.clone();
    let presented_presenter = presented.clone();
    let confirmations_presenter = confirmations.clone();
    let events_presenter = events.clone();
    let host = HostTurns::new(main.clone(), move |owner: usize, units: &[u16], live: Live| {
        let expected_first = expected_first_presenter.clone();
        let expected_second = expected_second_presenter.clone();
        let presented = presented_presenter.clone();
        let confirmations = confirmations_presenter.clone();
        let events = events_presenter.clone();
        presenter::confirm_with(owner, units, live, move |owner, doc, live| {
            assert_eq!(owner, 42);
            assert!(live());
            let is_first = doc.units.as_slice() == expected_first.as_slice();
            let is_second = doc.units.as_slice() == expected_second.as_slice();
            assert!(is_first || is_second, "confirmation snapshot must match the selected first or edited text exactly");
            assert!(!(is_first && is_second), "first and edited confirmation snapshots must stay distinct");
            confirmations.lock().unwrap().push(String::from_utf16(&doc.units).unwrap());
            presented.fetch_add(1, Ordering::SeqCst);
            events.lock().unwrap().push(if is_first { "confirm-first" } else { "confirm-edited" });
            Some(doc.units.clone())
        })
    });

    // Attempt 1: complete first body is read, then the synthetic TLS peer disconnects without
    // writing any HTTP response -> uncertain byok_after_handoff result, exactly one confirmation.
    host.stage(
        &owner,
        Draft { key_ref: profile.key_ref.clone(), text: first.clone(), expected_version: None },
        "ticket-first".into(),
    ).unwrap();
    super::NEXT_TURN_CA.with(|slot| slot.set(Some(ca.clone())));
    let first_counts = Arc::new(Counts::default());
    let first_result = std::thread::scope(|scope| {
        let server_cfg = cfg.clone();
        let server_listener = &listener;
        let first_text = first.clone();
        let server_counts = first_counts.clone();
        let server_events = events.clone();
        let server = scope.spawn(move || {
            let size = receive_one_body_then_disconnect(server_listener, server_cfg, &first_text, &server_counts);
            assert!(size > 65536);
            server_events.lock().unwrap().push("first-disconnect");
        });
        let reply = host.review(&owner, "ticket-first");
        server.join().unwrap();
        reply
    });
    assert_eq!(first_result, Err("byok_after_handoff"));
    assert_eq!(presented.load(Ordering::SeqCst), 1);
    assert_eq!(first_counts.connections.load(Ordering::SeqCst), 1);
    assert_eq!(first_counts.posts.load(Ordering::SeqCst), 1);
    assert_eq!(confirmations.lock().unwrap().len(), 1);
    assert_eq!(confirmations.lock().unwrap()[0], expected_first_display);
    events.lock().unwrap().push("first-uncertain-returned");
    no_connections(&listener);

    // Old ticket is consumed and cannot be replayed before any new staging.
    assert!(host.review(&owner, "ticket-first").is_err());
    assert!(host.cancel(&owner, "ticket-first").is_err());
    no_connections(&listener);
    assert_eq!(presented.load(Ordering::SeqCst), 1);
    assert_eq!(first_counts.connections.load(Ordering::SeqCst), 1);
    assert_eq!(first_counts.posts.load(Ordering::SeqCst), 1);
    events.lock().unwrap().push("old-ticket-after-first-rejected");

    // User edits the body and explicitly stages a new preview/ticket. Staging alone must not
    // confirm or send anything; old ticket access must neither consume nor alter the new slot.
    host.stage(
        &owner,
        Draft { key_ref: profile.key_ref.clone(), text: edited.clone(), expected_version: None },
        "ticket-edited".into(),
    ).unwrap();
    no_connections(&listener);
    assert_eq!(presented.load(Ordering::SeqCst), 1);
    assert_eq!(confirmations.lock().unwrap().len(), 1);
    assert_eq!(first_counts.connections.load(Ordering::SeqCst), 1);
    events.lock().unwrap().push("edited-staged");
    assert!(host.review(&owner, "ticket-first").is_err());
    assert!(host.cancel(&owner, "ticket-first").is_err());
    no_connections(&listener);
    assert_eq!(presented.load(Ordering::SeqCst), 1);
    assert_eq!(confirmations.lock().unwrap().len(), 1);
    events.lock().unwrap().push("old-ticket-after-restage-rejected");

    // Attempt 2: explicit review of the new ticket confirms only the edited body and gets a
    // strict successful HTTP 200 reply; the first body is never resent. The server publishes
    // readiness immediately before review and receives that readiness before confirmation, so
    // a stale-redelivery regression (e.g. automatically resending the first body after success)
    // surfaces as a wrong per-attempt bytes/order assertion instead of relying only on totals.
    super::NEXT_TURN_CA.with(|slot| slot.set(Some(ca)));
    let second_counts = Arc::new(Counts::default());
    let second_ready = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    let second_reply = r#"{"choices":[{"message":{"role":"assistant","content":"second-reconfirmed-ok"}}]}"#;
    let second_result = std::thread::scope(|scope| {
        let server_cfg = cfg.clone();
        let server_listener = &listener;
        let edited_text = edited.clone();
        let server_counts = second_counts.clone();
        let server_events = events.clone();
        let waiter_ready = second_ready.clone();
        let server = scope.spawn(move || {
            {
                let (lock, cv) = &*waiter_ready;
                *lock.lock().unwrap() = true;
                cv.notify_all();
            }
            let size = receive_one_counted_checked(
                server_listener,
                server_cfg,
                &edited_text,
                65536,
                second_reply,
                &server_counts,
            );
            assert!(size > 65536);
            server_events.lock().unwrap().push("second-200");
        });
        {
            let (lock, cv) = &*second_ready;
            let mut ready = lock.lock().unwrap();
            while !*ready {
                ready = cv.wait(ready).unwrap();
            }
        }
        let reply = host.review(&owner, "ticket-edited");
        server.join().unwrap();
        reply
    });
    assert_eq!(second_result, Ok("second-reconfirmed-ok".into()));
    assert_eq!(presented.load(Ordering::SeqCst), 2);
    let confirmed = confirmations.lock().unwrap().clone();
    assert_eq!(confirmed.len(), 2);
    assert_eq!(confirmed[0], expected_first_display);
    assert_eq!(confirmed[1], expected_second_display);
    assert_ne!(confirmed[0], confirmed[1]);
    assert_eq!(first_counts.connections.load(Ordering::SeqCst), 1);
    assert_eq!(first_counts.posts.load(Ordering::SeqCst), 1);
    assert_eq!(second_counts.connections.load(Ordering::SeqCst), 1);
    assert_eq!(second_counts.posts.load(Ordering::SeqCst), 1);
    events.lock().unwrap().push("second-success-returned");
    no_connections(&listener);

    // After success neither the old ticket nor the consumed new ticket can trigger another send.
    assert!(host.review(&owner, "ticket-edited").is_err());
    assert!(host.cancel(&owner, "ticket-edited").is_err());
    assert!(host.review(&owner, "ticket-first").is_err());
    assert!(host.cancel(&owner, "ticket-first").is_err());
    no_connections(&listener);
    assert_eq!(presented.load(Ordering::SeqCst), 2);
    assert_eq!(first_counts.connections.load(Ordering::SeqCst), 1);
    assert_eq!(second_counts.connections.load(Ordering::SeqCst), 1);
    events.lock().unwrap().push("post-success-replay-rejected");

    assert_eq!(
        events.lock().unwrap().clone(),
        vec![
            "confirm-first",
            "first-disconnect",
            "first-uncertain-returned",
            "old-ticket-after-first-rejected",
            "edited-staged",
            "old-ticket-after-restage-rejected",
            "confirm-edited",
            "second-200",
            "second-success-returned",
            "post-success-replay-rejected",
        ]
    );
    eprintln!("uncertain first attempt then explicit edited reconfirmation: per-attempt bytes, confirmations, order and old-ticket denial verified without background resend");
}

#[test]
fn edited_lf_unicode_uncertain_first_then_reconfirm_cancelled_sends_no_second_post() {
    let (ca, cfg) = super::models::tickets::wire_tls::identity();
    let cfg = Arc::new(cfg);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let session = Arc::new(Session {
        gate: Gate::new(temp.path(), "SyntheticOnly/edited-summary-tls-reconfirm-cancel").unwrap(),
        store: MemorySecrets::default(),
        generation: tokio::sync::watch::channel(0).0,
    });
    let req = Save {
        base_url: format!("https://{addr}/team/甲/v1/"),
        model: MODEL.into(),
        api_key: KEY.into(),
        previous_ref: None,
    };
    let profile = session.locked(|v| save(v, req, "q".repeat(43))).unwrap();
    let first = edited_lf_unicode_summary();
    let filler = "取消行𠮷\n".repeat(6000);
    let edited = format!("  二次取消摘要：首行中文😼\n第二行𠮷多字节 edited  \n{filler}末尾空格  END-EDITED-LF-CANCEL-4303  ");
    assert!(!first.contains('\r'));
    assert!(!edited.contains('\r'));
    assert_ne!(first, edited);
    assert!(edited.as_bytes().len() > 65536);
    assert_eq!(edited.matches('\n').count(), 6002);
    let expected_first_units = Arc::new(edited_lf_unicode_confirmation(addr));
    let expected_first_display = String::from_utf16(expected_first_units.as_slice()).unwrap();
    let mut edited_display = format!(
        "POST https://{addr}/team/%E7%94%B2/v1/chat/completions\r\n模型 / Model: \"模型/甲-\\\"A\\\"\"\r\n单条文本 / Only this text:\r\n  二次取消摘要：首行中文😼\r\n第二行𠮷多字节 edited  "
    );
    for _ in 0..6000 {
        edited_display.push_str("\r\n取消行𠮷");
    }
    edited_display.push_str("\r\n末尾空格  END-EDITED-LF-CANCEL-4303  \r\n--- 全文结束 / END ---");
    let expected_second_units = Arc::new(edited_display.encode_utf16().collect::<Vec<u16>>());
    let expected_second_display = String::from_utf16(expected_second_units.as_slice()).unwrap();
    assert_ne!(expected_first_display, expected_second_display);
    let mut current = None;
    let main = Main::attach(&mut current, "main", "main", 42, || session.clone()).unwrap();
    let owner = main.owner.clone();
    let presented = Arc::new(AtomicUsize::new(0));
    let confirmations = Arc::new(Mutex::new(Vec::<String>::new()));
    let events: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));
    let expected_first_presenter = expected_first_units.clone();
    let expected_second_presenter = expected_second_units.clone();
    let presented_presenter = presented.clone();
    let confirmations_presenter = confirmations.clone();
    let events_presenter = events.clone();
    let decline_second = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let decline_presenter = decline_second.clone();
    let host = HostTurns::new(main.clone(), move |owner: usize, units: &[u16], live: Live| {
        let expected_first = expected_first_presenter.clone();
        let expected_second = expected_second_presenter.clone();
        let presented = presented_presenter.clone();
        let confirmations = confirmations_presenter.clone();
        let events = events_presenter.clone();
        let decline = decline_presenter.load(Ordering::SeqCst);
        presenter::confirm_with(owner, units, live, move |owner, doc, live| {
            assert_eq!(owner, 42);
            assert!(live());
            let is_first = doc.units.as_slice() == expected_first.as_slice();
            let is_second = doc.units.as_slice() == expected_second.as_slice();
            assert!(is_first || is_second, "confirmation snapshot must match the first or edited text");
            assert!(!(is_first && is_second), "first and edited confirmation snapshots must differ");
            confirmations.lock().unwrap().push(String::from_utf16(&doc.units).unwrap());
            presented.fetch_add(1, Ordering::SeqCst);
            events.lock().unwrap().push("dialog-shown");
            if decline { None } else { Some(doc.units.clone()) }
        })
    });

    // Attempt 1: full edited body is read then the peer disconnects without putting any HTTP
    // response on the wire; the result is the uncertain post-handoff error, never success.
    host.stage(
        &owner,
        Draft { key_ref: profile.key_ref.clone(), text: first.clone(), expected_version: None },
        "ticket-first".into(),
    ).unwrap();
    super::NEXT_TURN_CA.with(|slot| slot.set(Some(ca.clone())));
    let first_counts = Arc::new(Counts::default());
    let first_result = std::thread::scope(|scope| {
        let server_cfg = cfg.clone();
        let server_listener = &listener;
        let first_text = first.clone();
        let server_counts = first_counts.clone();
        let server_events = events.clone();
        let server = scope.spawn(move || {
            let size = receive_one_body_then_disconnect(server_listener, server_cfg, &first_text, &server_counts);
            assert!(size > 65536);
            server_events.lock().unwrap().push("first-disconnect");
        });
        let reply = host.review(&owner, "ticket-first");
        server.join().unwrap();
        reply
    });
    assert_eq!(first_result, Err("byok_after_handoff"));
    assert_eq!(presented.load(Ordering::SeqCst), 1);
    assert_eq!(first_counts.connections.load(Ordering::SeqCst), 1);
    assert_eq!(first_counts.posts.load(Ordering::SeqCst), 1);
    assert_eq!(confirmations.lock().unwrap().clone(), vec![expected_first_display.clone()]);
    events.lock().unwrap().push("first-uncertain-returned");
    no_connections(&listener);

    // Old ticket is consumed; neither review nor cancel can act on it.
    assert!(host.review(&owner, "ticket-first").is_err());
    assert!(host.cancel(&owner, "ticket-first").is_err());
    events.lock().unwrap().push("old-ticket-after-first-rejected");
    no_connections(&listener);
    assert_eq!(presented.load(Ordering::SeqCst), 1);
    assert_eq!(first_counts.connections.load(Ordering::SeqCst), 1);
    assert_eq!(first_counts.posts.load(Ordering::SeqCst), 1);

    // User edits and explicitly stages a new confirmation ticket. Staging opens no connection.
    host.stage(
        &owner,
        Draft { key_ref: profile.key_ref.clone(), text: edited.clone(), expected_version: None },
        "ticket-edited".into(),
    ).unwrap();
    events.lock().unwrap().push("edited-staged");
    no_connections(&listener);
    assert_eq!(presented.load(Ordering::SeqCst), 1);
    assert_eq!(confirmations.lock().unwrap().len(), 1);
    assert_eq!(first_counts.connections.load(Ordering::SeqCst), 1);
    assert_eq!(first_counts.posts.load(Ordering::SeqCst), 1);

    // User cancels the second confirmation in the dialog (fake presenter returns None).
    // The second attempt still builds its client with the process-private test CA, then must
    // open zero connections and send zero POST bytes.
    super::NEXT_TURN_CA.with(|slot| slot.set(Some(ca)));
    decline_second.store(true, Ordering::SeqCst);
    assert_eq!(host.review(&owner, "ticket-edited"), Err(CANCELLED));
    events.lock().unwrap().push("second-confirm-cancelled");
    assert_eq!(presented.load(Ordering::SeqCst), 2);
    assert_eq!(
        confirmations.lock().unwrap().clone(),
        vec![expected_first_display, expected_second_display]
    );
    assert_eq!(first_counts.connections.load(Ordering::SeqCst), 1);
    assert_eq!(first_counts.posts.load(Ordering::SeqCst), 1);
    no_connections(&listener);

    // Bounded settle: no background retry or second POST appears after the cancelled dialog.
    std::thread::sleep(Duration::from_millis(100));
    no_connections(&listener);
    assert_eq!(first_counts.connections.load(Ordering::SeqCst), 1);
    assert_eq!(first_counts.posts.load(Ordering::SeqCst), 1);
    events.lock().unwrap().push("no-background-send-after-cancel");

    // Per HostTurns contract the cancelled new ticket is consumed (STALE), the old ticket
    // remains invalid, and neither review nor cancel can produce a late connection/send.
    assert_eq!(host.review(&owner, "ticket-edited"), Err(STALE));
    assert_eq!(host.cancel(&owner, "ticket-edited"), Err(STALE));
    assert!(host.review(&owner, "ticket-first").is_err());
    assert!(host.cancel(&owner, "ticket-first").is_err());
    no_connections(&listener);
    assert_eq!(first_counts.connections.load(Ordering::SeqCst), 1);
    assert_eq!(first_counts.posts.load(Ordering::SeqCst), 1);
    assert_eq!(presented.load(Ordering::SeqCst), 2);
    events.lock().unwrap().push("post-cancel-tickets-stale");

    assert_eq!(
        events.lock().unwrap().clone(),
        vec![
            "dialog-shown",
            "first-disconnect",
            "first-uncertain-returned",
            "old-ticket-after-first-rejected",
            "edited-staged",
            "dialog-shown",
            "second-confirm-cancelled",
            "no-background-send-after-cancel",
            "post-cancel-tickets-stale",
        ]
    );
    eprintln!("uncertain first attempt then cancelled second confirmation: one prior POST, zero second POST, second ticket STALE, old ticket rejected, no background retry");
}

#[test]
fn post_handoff_cancel_delayed_first_response_then_explicit_reconfirm_sends_only_new_post() {
    fn classify_io(result: std::io::Result<()>) -> (&'static str, Option<ErrorKind>) {
        match result {
            Ok(()) => ("ok", None),
            Err(error) => {
                let kind = error.kind();
                if matches!(
                    kind,
                    ErrorKind::BrokenPipe
                        | ErrorKind::ConnectionReset
                        | ErrorKind::ConnectionAborted
                        | ErrorKind::UnexpectedEof
                        | ErrorKind::WriteZero
                        | ErrorKind::NotConnected
                ) {
                    ("closed", Some(kind))
                } else {
                    ("unexpected", Some(kind))
                }
            }
        }
    }

    let (ca, cfg) = super::models::tickets::wire_tls::identity();
    let cfg = Arc::new(cfg);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let session = Arc::new(Session {
        gate: Gate::new(temp.path(), "SyntheticOnly/post-handoff-cancel-delayed").unwrap(),
        store: MemorySecrets::default(),
        generation: tokio::sync::watch::channel(0).0,
    });
    let req = Save {
        base_url: format!("https://{addr}/team/甲/v1/"),
        model: MODEL.into(),
        api_key: KEY.into(),
        previous_ref: None,
    };
    let profile = session.locked(|v| save(v, req, "q".repeat(43))).unwrap();
    let first = edited_lf_unicode_summary();
    let edited = reconfirmed_lf_unicode_summary();
    assert_ne!(first, edited, "second attempt must carry a genuinely changed body");
    let expected_first_units = Arc::new(edited_lf_unicode_confirmation(addr));
    let expected_second_units = Arc::new(reconfirmed_lf_unicode_confirmation(addr));
    let expected_first_display = String::from_utf16(expected_first_units.as_slice()).unwrap();
    let expected_second_display = String::from_utf16(expected_second_units.as_slice()).unwrap();
    assert_ne!(expected_first_display, expected_second_display);
    let mut current = None;
    let main = Main::attach(&mut current, "main", "main", 42, || session.clone()).unwrap();
    let owner = main.owner.clone();
    let presented = Arc::new(AtomicUsize::new(0));
    let confirmations = Arc::new(Mutex::new(Vec::<String>::new()));
    let events: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));
    let (second_confirm_entered_tx, second_confirm_entered_rx) = std::sync::mpsc::channel::<()>();
    let (allow_second_confirm_tx, allow_second_confirm_rx) = std::sync::mpsc::channel::<()>();
    let allow_second_confirm_rx = Arc::new(Mutex::new(allow_second_confirm_rx));
    let expected_first_presenter = expected_first_units.clone();
    let expected_second_presenter = expected_second_units.clone();
    let presented_presenter = presented.clone();
    let confirmations_presenter = confirmations.clone();
    let events_presenter = events.clone();
    let host = Arc::new(HostTurns::new(main.clone(), move |owner: usize, units: &[u16], live: Live| {
        let expected_first = expected_first_presenter.clone();
        let expected_second = expected_second_presenter.clone();
        let presented = presented_presenter.clone();
        let confirmations = confirmations_presenter.clone();
        let events = events_presenter.clone();
        let confirm_entered = second_confirm_entered_tx.clone();
        let allow_confirm = allow_second_confirm_rx.clone();
        presenter::confirm_with(owner, units, live, move |owner, doc, live| {
            assert_eq!(owner, 42);
            assert!(live());
            let is_first = doc.units.as_slice() == expected_first.as_slice();
            let is_second = doc.units.as_slice() == expected_second.as_slice();
            assert!(is_first || is_second, "confirmation snapshot must match first or edited text");
            assert!(!(is_first && is_second), "first and edited confirmation snapshots must stay distinct");
            if is_second {
                if confirm_entered.send(()).is_err() {
                    return None;
                }
                if allow_confirm.lock().unwrap().recv_timeout(TIMEOUT).is_err() {
                    return None;
                }
            }
            confirmations.lock().unwrap().push(String::from_utf16(&doc.units).unwrap());
            presented.fetch_add(1, Ordering::SeqCst);
            events.lock().unwrap().push(if is_first { "confirm-first" } else { "confirm-second" });
            Some(doc.units.clone())
        })
    }));

    let (first_request_read_tx, first_request_read_rx) = std::sync::mpsc::channel::<()>();
    let (release_first_response_tx, release_first_response_rx) = std::sync::mpsc::channel::<()>();
    let (first_write_done_tx, first_write_done_rx) = std::sync::mpsc::channel::<()>();
    let (second_request_read_tx, second_request_read_rx) = std::sync::mpsc::channel::<()>();
    let (release_second_response_tx, release_second_response_rx) = std::sync::mpsc::channel::<()>();
    let (second_write_done_tx, second_write_done_rx) = std::sync::mpsc::channel::<()>();
    let (review1_done_tx, review1_done_rx) = std::sync::mpsc::channel::<()>();
    let (review2_done_tx, review2_done_rx) = std::sync::mpsc::channel::<()>();
    let first_counts = Arc::new(Counts::default());
    let second_counts = Arc::new(Counts::default());
    let wait_done = Duration::from_secs(10);

    let v1 = host.slot_version(&owner).unwrap();
    host.stage_expected(
        &owner,
        Draft { key_ref: profile.key_ref.clone(), text: first.clone(), expected_version: Some(v1.clone()) },
        "ticket-first".into(),
    ).unwrap();

    std::thread::scope(|scope| {
        let host_review1 = host.clone();
        let owner_review1 = owner.clone();
        let ca_review1 = ca.clone();
        let review1_done = review1_done_tx;
        let review1 = scope.spawn(move || {
            super::NEXT_TURN_CA.with(|slot| slot.set(Some(ca_review1)));
            let result = host_review1.review(&owner_review1, "ticket-first");
            let _ = review1_done.send(());
            result
        });

        let first_text = first.clone();
        let server_cfg1 = cfg.clone();
        let server_listener1 = &listener;
        let server_counts1 = first_counts.clone();
        let server_events1 = events.clone();
        let server1 = scope.spawn(move || -> (&'static str, &'static str, Option<ErrorKind>, Option<ErrorKind>) {
            let (mut tls, size) = receive_one_request(server_listener1, server_cfg1, &first_text, 65536, &server_counts1);
            assert!(size > 65536);
            server_events1.lock().unwrap().push("first-request-read");
            if first_request_read_tx.send(()).is_err() {
                return ("skipped", "skipped", None, None);
            }
            if release_first_response_rx.recv_timeout(TIMEOUT).is_err() {
                return ("skipped", "skipped", None, None);
            }
            let old_reply = r#"{"choices":[{"message":{"role":"assistant","content":"late-first-response-must-not-surface"}}]}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{old_reply}",
                old_reply.len()
            );
            // Record the actual write and flush outcomes. Ok only means this old
            // TLS stream accepted bytes locally; it does not prove delivery. A
            // closed-connection error only records this old socket failing at
            // this observation point; it does not prove cancellation caused it.
            let write_result = tls.write_all(response.as_bytes());
            let flush_result = tls.flush();
            drop(tls);
            let (write_kind, write_err) = classify_io(write_result);
            let (flush_kind, flush_err) = classify_io(flush_result);
            server_events1.lock().unwrap().push("late-first-response-attempted");
            let _ = first_write_done_tx.send(());
            (write_kind, flush_kind, write_err, flush_err)
        });

        first_request_read_rx.recv_timeout(wait_done).expect("first TLS POST was not received in time");
        let handed = host.cancel(&owner, "ticket-first").expect("post-handoff cancel must succeed");
        assert!(handed, "cancel after handoff must report handed true");
        events.lock().unwrap().push("cancel-after-handoff-true");
        // Immediately allow the old endpoint to attempt its response, without
        // waiting for or joining review1.
        release_first_response_tx.send(()).expect("first server exited before delayed write release");
        first_write_done_rx.recv_timeout(wait_done).expect("old delayed response write did not finish");
        let (write_kind, flush_kind, write_err, flush_err) = server1.join().expect("first TLS server thread panicked");
        assert!(matches!(write_kind, "ok" | "closed"), "unexpected old response write error kind: {:?}", write_err);
        assert!(matches!(flush_kind, "ok" | "closed"), "unexpected old response flush error kind: {:?}", flush_err);
        events.lock().unwrap().push("late-first-write-result-recorded");
        review1_done_rx.recv_timeout(wait_done).expect("first review did not return after cancel");
        let first_result = review1.join().expect("first review thread panicked");
        assert_eq!(first_result, Err("byok_after_handoff"));
        events.lock().unwrap().push("first-after-handoff");
        assert_eq!(presented.load(Ordering::SeqCst), 1);
        assert_eq!(first_counts.connections.load(Ordering::SeqCst), 1);
        assert_eq!(first_counts.posts.load(Ordering::SeqCst), 1);
        assert_eq!(host.review(&owner, "ticket-first"), Err(STALE));
        assert_eq!(host.cancel(&owner, "ticket-first"), Err(STALE));
        no_connections(&listener);

        let v2 = host.slot_version(&owner).unwrap();
        assert_ne!(v1, v2, "post-handoff cancel must advance the slot version");
        assert_eq!(
            host.stage_expected(
                &owner,
                Draft { key_ref: profile.key_ref.clone(), text: edited.clone(), expected_version: Some(v1.clone()) },
                "stale-version".into(),
            ),
            Err(STALE)
        );
        no_connections(&listener);
        assert_eq!(presented.load(Ordering::SeqCst), 1);
        assert_eq!(first_counts.connections.load(Ordering::SeqCst), 1);
        assert_eq!(second_counts.connections.load(Ordering::SeqCst), 0);
        assert_eq!(second_counts.posts.load(Ordering::SeqCst), 0);
        host.stage_expected(
            &owner,
            Draft { key_ref: profile.key_ref.clone(), text: edited.clone(), expected_version: Some(v2) },
            "ticket-edited".into(),
        ).unwrap();
        events.lock().unwrap().push("edited-staged");
        assert_eq!(host.review(&owner, "ticket-first"), Err(STALE));
        assert_eq!(host.cancel(&owner, "ticket-first"), Err(STALE));
        no_connections(&listener);
        assert_eq!(presented.load(Ordering::SeqCst), 1);
        assert_eq!(first_counts.connections.load(Ordering::SeqCst), 1);
        assert_eq!(first_counts.posts.load(Ordering::SeqCst), 1);
        assert_eq!(second_counts.connections.load(Ordering::SeqCst), 0);
        assert_eq!(second_counts.posts.load(Ordering::SeqCst), 0);

        let host_review2 = host.clone();
        let owner_review2 = owner.clone();
        let ca_review2 = ca.clone();
        let review2_done = review2_done_tx;
        let review2 = scope.spawn(move || {
            super::NEXT_TURN_CA.with(|slot| slot.set(Some(ca_review2)));
            let result = host_review2.review(&owner_review2, "ticket-edited");
            let _ = review2_done.send(());
            result
        });

        let edited_text = edited.clone();
        let server_cfg2 = cfg.clone();
        let server_listener2 = &listener;
        let server_counts2 = second_counts.clone();
        let server_events2 = events.clone();
        let server2 = scope.spawn(move || {
            let (mut tls, size) = receive_one_request(server_listener2, server_cfg2, &edited_text, 65536, &server_counts2);
            assert!(size > 65536);
            server_events2.lock().unwrap().push("second-request-read");
            if second_request_read_tx.send(()).is_err() {
                return;
            }
            if release_second_response_rx.recv_timeout(TIMEOUT).is_err() {
                return;
            }
            let reply = r#"{"choices":[{"message":{"role":"assistant","content":"second-reconfirmed-ok"}}]}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{reply}",
                reply.len()
            );
            tls.write_all(response.as_bytes()).expect("second response must write");
            tls.flush().expect("second response must flush");
            assert!(match tls.read(&mut [0]) {
                Ok(n) => n == 0,
                Err(e) => matches!(e.kind(), ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset),
            });
            drop(tls);
            server_events2.lock().unwrap().push("second-200");
            let _ = second_write_done_tx.send(());
        });

        second_confirm_entered_rx.recv_timeout(wait_done).expect("second confirmation was not presented in time");
        // Deterministic sync point before the second explicit confirmation is approved:
        // no second connection/POST may exist yet.
        assert_eq!(presented.load(Ordering::SeqCst), 1);
        assert_eq!(confirmations.lock().unwrap().len(), 1);
        assert_eq!(first_counts.connections.load(Ordering::SeqCst), 1);
        assert_eq!(first_counts.posts.load(Ordering::SeqCst), 1);
        assert_eq!(second_counts.connections.load(Ordering::SeqCst), 0);
        assert_eq!(second_counts.posts.load(Ordering::SeqCst), 0);
        no_connections(&listener);
        events.lock().unwrap().push("second-confirm-waiting");
        allow_second_confirm_tx.send(()).expect("second confirmation waiter gone");
        second_request_read_rx.recv_timeout(wait_done).expect("second TLS POST was not received in time");
        assert_eq!(second_counts.connections.load(Ordering::SeqCst), 1);
        assert_eq!(second_counts.posts.load(Ordering::SeqCst), 1);
        assert_eq!(
            first_counts.connections.load(Ordering::SeqCst) + second_counts.connections.load(Ordering::SeqCst),
            2
        );
        assert_eq!(
            first_counts.posts.load(Ordering::SeqCst) + second_counts.posts.load(Ordering::SeqCst),
            2
        );
        no_connections(&listener);
        release_second_response_tx.send(()).expect("second server exited before response release");
        second_write_done_rx.recv_timeout(wait_done).expect("second response write timed out");
        server2.join().expect("second TLS server thread panicked");
        review2_done_rx.recv_timeout(wait_done).expect("second review did not return after response");
        let second_result = review2.join().expect("second review thread panicked");
        assert_eq!(second_result, Ok("second-reconfirmed-ok".into()));
        events.lock().unwrap().push("second-success-returned");
        assert_eq!(presented.load(Ordering::SeqCst), 2);
        let confirmed = confirmations.lock().unwrap().clone();
        assert_eq!(confirmed.len(), 2);
        assert_eq!(confirmed[0], expected_first_display);
        assert_eq!(confirmed[1], expected_second_display);
        assert_ne!(confirmed[0], confirmed[1]);
        assert_eq!(first_counts.connections.load(Ordering::SeqCst), 1);
        assert_eq!(first_counts.posts.load(Ordering::SeqCst), 1);
        assert_eq!(second_counts.connections.load(Ordering::SeqCst), 1);
        assert_eq!(second_counts.posts.load(Ordering::SeqCst), 1);
        assert!(host.review(&owner, "ticket-edited").is_err());
        assert!(host.cancel(&owner, "ticket-edited").is_err());
        assert!(host.review(&owner, "ticket-first").is_err());
        assert!(host.cancel(&owner, "ticket-first").is_err());
        no_connections(&listener);
        events.lock().unwrap().push("post-success-replay-rejected");

        assert_eq!(
            events.lock().unwrap().clone(),
            vec![
                "confirm-first",
                "first-request-read",
                "cancel-after-handoff-true",
                "late-first-response-attempted",
                "late-first-write-result-recorded",
                "first-after-handoff",
                "edited-staged",
                "second-confirm-waiting",
                "confirm-second",
                "second-request-read",
                "second-200",
                "second-success-returned",
                "post-success-replay-rejected",
            ]
        );
    });
}

#[test]
fn controlled_tls_failures_count_connections_posts_and_never_retry() {
    let (ca, cfg) = super::models::tickets::wire_tls::identity();
    let cfg = Arc::new(cfg);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let session = Arc::new(Session {
        gate: Gate::new(temp.path(), "SyntheticOnly/edited-summary-tls-failure").unwrap(),
        store: MemorySecrets::default(),
        generation: tokio::sync::watch::channel(0).0,
    });
    let req = Save {
        base_url: format!("https://{addr}/team/甲/v1/"),
        model: MODEL.into(),
        api_key: KEY.into(),
        previous_ref: None,
    };
    let profile = session.locked(|v| save(v, req, "q".repeat(43))).unwrap();
    let edited = edited_lf_unicode_summary();
    let expected_units = Arc::new(edited_lf_unicode_confirmation(addr));
    let mut current = None;
    let main = Main::attach(&mut current, "main", "main", 42, || session.clone()).unwrap();
    let owner = main.owner.clone();
    let expected_presenter = expected_units.clone();
    let host = HostTurns::new(main.clone(), move |owner: usize, units: &[u16], live: Live| {
        let expected = expected_presenter.clone();
        presenter::confirm_with(owner, units, live, move |owner, doc, live| {
            assert_eq!(owner, 42);
            assert!(live());
            assert_eq!(doc.units.as_slice(), expected.as_slice());
            Some(doc.units.clone())
        })
    });
    let stage = |id: &str| {
        host.stage(
            &owner,
            Draft { key_ref: profile.key_ref.clone(), text: edited.clone(), expected_version: None },
            id.into(),
        ).unwrap();
    };

    // 1. Controlled TLS handshake failure: one loopback connection opened, no POST parsed, no retry.
    stage("tls-handshake-fail");
    let handshake_counts = Arc::new(Counts::default());
    super::NEXT_TURN_CA.with(|slot| slot.set(Some(ca.clone())));
    let counts_server = handshake_counts.clone();
    let result = std::thread::scope(|scope| {
        let server_listener = &listener;
        let server = scope.spawn(move || {
            let tcp = accept_one(server_listener);
            counts_server.connections.fetch_add(1, Ordering::SeqCst);
            drop(tcp);
        });
        let reply = host.review(&owner, "tls-handshake-fail");
        server.join().unwrap();
        reply
    });
    assert_eq!(result, Err("byok_after_handoff"));
    assert_eq!(handshake_counts.connections.load(Ordering::SeqCst), 1);
    assert_eq!(handshake_counts.posts.load(Ordering::SeqCst), 0);
    no_connections(&listener);

    // 2. Controlled failure after TLS established and one POST parsed: one connection, one POST, no retry.
    stage("tls-503");
    let failure_counts = Arc::new(Counts::default());
    super::NEXT_TURN_CA.with(|slot| slot.set(Some(ca)));
    let counts_server = failure_counts.clone();
    let cfg_server = cfg.clone();
    let result = std::thread::scope(|scope| {
        let server_listener = &listener;
        let original = edited.clone();
        let server = scope.spawn(move || {
            let _ = receive_one_counted(
                server_listener,
                cfg_server,
                &original,
                "503 Service Unavailable",
                r#"{"error":"synthetic TLS failure"}"#,
                &counts_server,
            );
        });
        let reply = host.review(&owner, "tls-503");
        server.join().unwrap();
        reply
    });
    assert_eq!(result, Err("byok_after_handoff"));
    assert_eq!(failure_counts.connections.load(Ordering::SeqCst), 1);
    assert_eq!(failure_counts.posts.load(Ordering::SeqCst), 1);
    no_connections(&listener);
    assert!(host.review(&owner, "tls-503").is_err());
    assert!(host.cancel(&owner, "tls-503").is_err());
}

#[test]
fn confirmed_post_307_reports_fixed_failure_once_without_follow_or_body_replay() {
    let (ca, cfg) = super::models::tickets::wire_tls::identity();
    let cfg = Arc::new(cfg);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let sink = TcpListener::bind("127.0.0.1:0").unwrap();
    sink.set_nonblocking(true).unwrap();
    let sink_addr = sink.local_addr().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let session = Arc::new(Session {
        gate: Gate::new(temp.path(), "SyntheticOnly/confirmed-post-307").unwrap(),
        store: MemorySecrets::default(),
        generation: tokio::sync::watch::channel(0).0,
    });
    let req = Save {
        base_url: format!("https://{addr}/team/甲/v1/"),
        model: MODEL.into(),
        api_key: KEY.into(),
        previous_ref: None,
    };
    let profile = session.locked(|v| save(v, req, "q".repeat(43))).unwrap();
    let edited = edited_lf_unicode_summary();
    let expected_units = Arc::new(edited_lf_unicode_confirmation(addr));
    let confirmations = Arc::new(AtomicUsize::new(0));
    let mut current = None;
    let main = Main::attach(&mut current, "main", "main", 42, || session.clone()).unwrap();
    let owner = main.owner.clone();
    let expected_presenter = expected_units.clone();
    let confirmation_count = confirmations.clone();
    let host = HostTurns::new(main.clone(), move |owner: usize, units: &[u16], live: Live| {
        let expected = expected_presenter.clone();
        let count = confirmation_count.clone();
        presenter::confirm_with(owner, units, live, move |owner, doc, live| {
            assert_eq!(owner, 42);
            assert!(live());
            assert_eq!(doc.units.as_slice(), expected.as_slice());
            assert_eq!(count.fetch_add(1, Ordering::SeqCst), 0);
            Some(doc.units.clone())
        })
    });
    host.stage(
        &owner,
        Draft { key_ref: profile.key_ref.clone(), text: edited.clone(), expected_version: None },
        "post-307".into(),
    ).unwrap();
    let counts = Arc::new(Counts::default());
    super::NEXT_TURN_CA.with(|slot| slot.set(Some(ca)));
    let counts_server = counts.clone();
    let original = edited.clone();
    let cfg_server = cfg.clone();
    let reply = std::thread::scope(|scope| {
        let listener_ref = &listener;
        let server = scope.spawn(move || {
            let (mut tls, _size) = receive_one_request(
                listener_ref, cfg_server, &original, 65536, &counts_server,
            );
            let response = format!(
                "HTTP/1.1 307 Temporary Redirect\r\nLocation: https://{sink_addr}/redirect-target\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
            );
            tls.write_all(response.as_bytes())
                .expect("307 response must write completely");
            tls.flush().expect("307 response must flush");
            // The client must not pipeline a replayed request on this connection.
            assert!(match tls.read(&mut [0]) {
                Ok(0) => true,
                Ok(_) => false,
                Err(e) => matches!(
                    e.kind(),
                    ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset
                ),
            });
        });
        host.review(&owner, "post-307")
    });
    assert_eq!(reply, Err("byok_after_handoff"));
    assert_eq!(confirmations.load(Ordering::SeqCst), 1);
    assert_eq!(counts.connections.load(Ordering::SeqCst), 1);
    assert_eq!(counts.posts.load(Ordering::SeqCst), 1);
    no_connections(&listener);
    no_connections(&sink);
    assert!(host.review(&owner, "post-307").is_err());
    assert!(host.cancel(&owner, "post-307").is_err());
}

#[test]
fn three_confirmed_rounds_fixed_vector_use_actual_reqwest_loopback_once_per_post() {
    fn run_case(required_path: bool) {
    const REQUEST_HEX: [&str; 3] = [
        "7b226d65737361676573223a5b7b22636f6e74656e74223a22554e53454c45435445442d4f4c4445522d524f554e442d41534b2d53454e54494e454c2d3533302d353534222c22726f6c65223a2275736572227d5d2c226d6f64656c223a22e6a8a1e59e8b2fe794b22d5c22415c22222c2273747265616d223a66616c73657d",
        "7b226d65737361676573223a5b7b22636f6e74656e74223a22e7acace4b880e8bdaee997aee9a298efbc9a5c22e5bc95e58fb7e9878ce79a84e997aee6b3955c2220e4bf9de7959920433a5c5c73796e7468657469635c5c726f756e645c5c706174685c6ee7acace4ba8ce8a18cefbc9af0a0aeb7f09f98bc20e5a49ae5ad97e88a82222c22726f6c65223a2275736572227d5d2c226d6f64656c223a22e6a8a1e59e8b2fe794b22d5c22415c22222c2273747265616d223a66616c73657d",
        "7b226d65737361676573223a5b7b22636f6e74656e74223a2250726576696f757320726f756e64202873656c656374656420512641295c6e557365723a5c6ee7acace4b880e8bdaee997aee9a298efbc9a5c22e5bc95e58fb7e9878ce79a84e997aee6b3955c2220e4bf9de7959920433a5c5c73796e7468657469635c5c726f756e645c5c706174685c6ee7acace4ba8ce8a18cefbc9af0a0aeb7f09f98bc20e5a49ae5ad97e88a825c6e417373697374616e743a5c6ee7acace4b880e8bdaee59b9ee7ad94efbc9ae4bf9de79599204c4620e4b88e205c22e5bc95e58fb75c22e380815c5ce58f8de6969ce7babf5c5c20e58f8ae5ad97e99da25c5c6ee5ba8fe588975c6ee69cabe8a18cefbc9ae4b8ade69687f09f98bcf0a0aeb75c6e43757272656e74206d6573736167652028726f756e642033293a5c6e2020e5bd93e5898de8bdaeefbc9ae9a696e8a18c204c4620e69687e69cac20f09f98bcf0a0aeb75c6ee7acace4ba8ce8a18c205c22e58f8ce5bc95e58fb75c2220e4b88e20433a5c5c73796e7468657469635c5c63757272656e745c5c706174685c5c66696c652e7478745c6ee7acace4b889e8a18ce5ad97e99da25c5c6ee4b88de698afe68da2e8a18ce38081e58f8de6969ce7babf5c5c5c5ce7bb93e5b0bee5928ce5bc95e58fb75c2220205c6ee7acace59b9be8a18c20e5b0bee7a9bae6a0bc2020222c22726f6c65223a2275736572227d5d2c226d6f64656c223a22e6a8a1e59e8b2fe794b22d5c22415c22222c2273747265616d223a66616c73657d",
    ];
    const REPLY_HEX: [&str; 3] = [
        "7b2263686f69636573223a5b7b226d657373616765223a7b22636f6e74656e74223a22554e53454c45435445442d4f4c4445522d524f554e442d414e535745522d53454e54494e454c2d3533302d353534222c22726f6c65223a22617373697374616e74227d7d5d7d",
        "7b2263686f69636573223a5b7b226d657373616765223a7b22636f6e74656e74223a22e7acace4b880e8bdaee59b9ee7ad94efbc9ae4bf9de79599204c4620e4b88e205c22e5bc95e58fb75c22e380815c5ce58f8de6969ce7babf5c5c20e58f8ae5ad97e99da25c5c6ee5ba8fe588975c6ee69cabe8a18cefbc9ae4b8ade69687f09f98bcf0a0aeb7222c22726f6c65223a22617373697374616e74227d7d5d7d",
        "7b2263686f69636573223a5b7b226d657373616765223a7b22636f6e74656e74223a2266697865642d766563746f722d7265636569766564222c22726f6c65223a22617373697374616e74227d7d5d7d",
    ];
    const REQUEST_LEN: [usize; 3] = [128, 191, 572];
    const REPLY_LEN: [usize; 3] = [105, 161, 80];
    const REQUEST_SHA: [&str; 3] = [
        "3c03a33a2e0d8b9cb3136c85cc159d221ec5a6c52e0b422d1fb3959cbcb99f3f",
        "ee70d7e2296e89eb239b3f845cccc6bf3f86403537519e44e4a8ba77c2966f43",
        "a349d3bc04a78803134a2e278de5ee25923f2e714f411020a386c6316b8bd823",
    ];
    const REPLY_SHA: [&str; 3] = [
        "955b9d0e0a8b010552d36526413ded426489b58696c5c46bdc2eade1002ed416",
        "d17e2fcfed9e67e7578d5e0c8f9e78c02c4d3d9d5fbc579275b67f67ade4e54a",
        "92c5dde610c76c3a28f7f45f69bdbe1ea4acce23f126f2dce6fea3cb3071168e",
    ];

    fn decode_hex(value: &str) -> Vec<u8> {
        let bytes = value.as_bytes();
        assert_eq!(bytes.len() % 2, 0);
        let digit = |byte: u8| -> u8 {
            match byte {
                b'0'..=b'9' => byte - b'0',
                b'a'..=b'f' => byte - b'a' + 10,
                _ => panic!("hex digit"),
            }
        };
        let mut out = Vec::with_capacity(bytes.len() / 2);
        for pair in bytes.chunks_exact(2) {
            out.push((digit(pair[0]) << 4) | digit(pair[1]));
        }
        out
    }

    fn serve_one_fixed_round(
        listener: &TcpListener,
        config: Arc<rustls::ServerConfig>,
        expected_request: &[u8],
        expected_sha: &str,
        forbidden_history: &[&[u8]],
        reply_body: &[u8],
        counts: &Counts,
    ) {
        let tcp = accept_one(listener);
        counts.connections.fetch_add(1, Ordering::SeqCst);
        tcp.set_nonblocking(false).unwrap();
        tcp.set_read_timeout(Some(TIMEOUT)).unwrap();
        tcp.set_write_timeout(Some(TIMEOUT)).unwrap();
        let mut tls =
            rustls::StreamOwned::new(rustls::ServerConnection::new(config).unwrap(), tcp);
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            assert!(head.len() < 16384);
            let mut byte = [0];
            tls.read_exact(&mut byte).unwrap();
            head.push(byte[0]);
        }
        let mut lines = std::str::from_utf8(&head).unwrap().lines();
        assert_eq!(
            lines.next(),
            Some("POST /team/%E7%94%B2/v1/chat/completions HTTP/1.1")
        );
        let fields: Vec<_> = lines
            .filter(|line| !line.is_empty())
            .map(|line| line.split_once(':').unwrap())
            .collect();
        let header = |name: &str| {
            let mut matches = fields
                .iter()
                .filter(|(key, _)| key.eq_ignore_ascii_case(name));
            let value = matches.next().unwrap().1.trim();
            assert!(matches.next().is_none());
            value
        };
        assert_eq!(
            header("host"),
            listener.local_addr().unwrap().to_string()
        );
        let authorization = format!("Bearer {KEY}");
        assert_eq!(header("authorization"), authorization.as_str());
        assert_eq!(header("content-type"), "application/json");
        assert!(!fields
            .iter()
            .any(|(key, _)| key.eq_ignore_ascii_case("transfer-encoding")));
        assert_eq!(
            header("content-length").parse::<usize>().unwrap(),
            expected_request.len()
        );
        let mut body = vec![0; expected_request.len()];
        tls.read_exact(&mut body).unwrap();
        counts.posts.fetch_add(1, Ordering::SeqCst);
        assert_eq!(body.len(), expected_request.len());
        assert_eq!(
            plinth_core::hash::sha256_bytes(&body),
            expected_sha,
            "received raw POST body must match independent fixed SHA-256"
        );
        for token in forbidden_history {
            assert!(
                !body.windows(token.len()).any(|window| window == *token),
                "received raw POST body excludes unselected history"
            );
        }
        assert_eq!(
            body, expected_request,
            "raw POST body must equal independent fixed bytes"
        );
        let response_head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
            reply_body.len()
        );
        tls.write_all(response_head.as_bytes()).unwrap();
        tls.write_all(reply_body).unwrap();
        tls.flush().unwrap();
        assert!(match tls.read(&mut [0]) {
            Ok(0) => true,
            Ok(_) => false,
            Err(error) => matches!(
                error.kind(),
                ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset
            ),
        });
    }

    let vector: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../tools/byok-rounds-fixed-vector.json"
    ))
    .expect("fixed round vector JSON");
    let texts = [
        vector["unselectedOlderRoundAsk"]
            .as_str()
            .expect("round 1 text")
            .to_owned(),
        vector["previousAsk"]
            .as_str()
            .expect("round 2 text")
            .to_owned(),
        vector["expectedPreview"]
            .as_str()
            .expect("round 3 preview")
            .to_owned(),
    ];
    let expected_answers = [
        vector["unselectedOlderRoundAnswer"]
            .as_str()
            .expect("round 1 answer")
            .to_owned(),
        vector["previousAnswer"]
            .as_str()
            .expect("round 2 answer")
            .to_owned(),
        "fixed-vector-received".to_owned(),
    ];
    let forbidden_history: Vec<&[u8]> = vec![
        vector["unselectedHistorySentinel"].as_str().unwrap().as_bytes(),
        vector["unselectedOlderRoundAsk"].as_str().unwrap().as_bytes(),
        vector["unselectedOlderRoundAnswer"].as_str().unwrap().as_bytes(),
        b"LOCAL-HISTORY-MUST-STAY-OUTSIDE",
        b"LOCAL-DRAFT-MUST-STAY-OUTSIDE",
    ];
    let expected_display_body = vector["expectedDisplayBody"]
        .as_str()
        .expect("expectedDisplayBody")
        .to_owned();
    let requests: Vec<Vec<u8>> = REQUEST_HEX.iter().map(|value| decode_hex(*value)).collect();
    let replies: Vec<Vec<u8>> = REPLY_HEX.iter().map(|value| decode_hex(*value)).collect();
    for index in 0..3 {
        assert_eq!(requests[index].len(), REQUEST_LEN[index]);
        assert_eq!(replies[index].len(), REPLY_LEN[index]);
        assert_eq!(
            plinth_core::hash::sha256_bytes(&requests[index]),
            REQUEST_SHA[index]
        );
        assert_eq!(
            plinth_core::hash::sha256_bytes(&replies[index]),
            REPLY_SHA[index]
        );
    }

    let (ca, cfg) = super::models::tickets::wire_tls::identity();
    let cfg = Arc::new(cfg);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let session = Arc::new(Session {
        gate: Gate::new(temp.path(), "SyntheticOnly/fixed-three-round-tls").unwrap(),
        store: MemorySecrets::default(),
        generation: tokio::sync::watch::channel(0).0,
    });
    let req = Save {
        base_url: format!("https://{addr}/team/甲/v1/"),
        model: MODEL.into(),
        api_key: KEY.into(),
        previous_ref: None,
    };
    let profile = session.locked(|v| save(v, req, "q".repeat(43))).unwrap();
    let confirmations = Arc::new(AtomicUsize::new(0));
    let presented_displays = Arc::new(Mutex::new(Vec::<Vec<u16>>::new()));
    let mut current = None;
    let main = Main::attach(&mut current, "main", "main", 42, || session.clone()).unwrap();
    let owner = main.owner.clone();
    let confirmation_count = confirmations.clone();
    let presented_presenter = presented_displays.clone();
    let host = HostTurns::new(main.clone(), move |owner: usize, units: &[u16], live: Live| {
        assert_eq!(owner, 42);
        assert!(live());
        assert!(!units.is_empty());
        let count = confirmation_count.clone();
        let presented = presented_presenter.clone();
        presenter::confirm_with(owner, units, live, move |owner, doc, live| {
            assert_eq!(owner, 42);
            assert!(live());
            assert!(!doc.units.is_empty());
            count.fetch_add(1, Ordering::SeqCst);
            presented.lock().unwrap().push(doc.units.clone());
            Some(doc.units.clone())
        })
    });
    let counts = Arc::new(Counts::default());
    let counts_server = counts.clone();
    let expected_r3_display: Vec<u16> = format!(
        "POST https://{addr}/team/%E7%94%B2/v1/chat/completions\r\n模型 / Model: \"模型/甲-\\\"A\\\"\"\r\n单条文本 / Only this text:\r\n{expected_display_body}\r\n--- 全文结束 / END ---"
    )
    .encode_utf16()
    .collect();
    let results = std::thread::scope(|scope| {
        let listener_ref = &listener;
        let requests_server = &requests;
        let replies_server = &replies;
        let forbidden_server = &forbidden_history;
        let server = scope.spawn(move || {
            for index in 0..3 {
                let forbidden: &[&[u8]] = if index == 0 {
                    &[]
                } else {
                    forbidden_server.as_slice()
                };
                serve_one_fixed_round(
                    listener_ref,
                    cfg.clone(),
                    &requests_server[index],
                    REQUEST_SHA[index],
                    forbidden,
                    &replies_server[index],
                    &counts_server,
                );
                assert_eq!(
                    counts_server.connections.load(Ordering::SeqCst),
                    index + 1,
                    "cumulative connections after completed round"
                );
                assert_eq!(
                    counts_server.posts.load(Ordering::SeqCst),
                    index + 1,
                    "cumulative POSTs after completed round"
                );
            }
        });
        let mut answers = Vec::new();
        for index in 0..3 {
            super::NEXT_TURN_CA.with(|slot| slot.set(Some(ca.clone())));
            let id = format!("fixed-three-round-{}", index + 1);
            if required_path {
                let version = host.slot_version(&owner).unwrap();
                host.stage_expected(
                    &owner,
                    Draft {
                        key_ref: profile.key_ref.clone(),
                        text: texts[index].clone(),
                        expected_version: Some(version),
                    },
                    id.clone(),
                )
                .unwrap();
            } else {
                host.stage(
                    &owner,
                    Draft {
                        key_ref: profile.key_ref.clone(),
                        text: texts[index].clone(),
                        expected_version: None,
                    },
                    id.clone(),
                )
                .unwrap();
            }
            let answer = host.review(&owner, &id).unwrap();
            assert_eq!(
                confirmations.load(Ordering::SeqCst),
                index + 1,
                "one explicit confirmation per round"
            );
            {
                let displays = presented_displays.lock().unwrap();
                assert_eq!(displays.len(), index + 1, "one display captured per round");
                if index == 2 {
                    assert_eq!(
                        displays[index].as_slice(),
                        expected_r3_display.as_slice(),
                        "round 3 display body must equal frozen expectedDisplayBody"
                    );
                }
            }
            assert_eq!(
                answer, expected_answers[index],
                "parsed answer must match the fixed round answer"
            );
            answers.push(answer);
        }
        server.join().unwrap();
        answers
    });
    assert_eq!(results, expected_answers);
    assert_eq!(confirmations.load(Ordering::SeqCst), 3);
    assert_eq!(counts.connections.load(Ordering::SeqCst), 3);
    assert_eq!(counts.posts.load(Ordering::SeqCst), 3);
    no_connections(&listener);
    }

    run_case(false);
    run_case(true);
}

#[test]
fn selected_previous_round_fixed_vector_display_and_single_json_post_body_match() {
    // One fixed vector is shared with tools/test-byok-rounds-fixed-vector.mjs.
    // Its expected display body is pre-written independently, not generated by Document::new.
    let vector: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../tools/byok-rounds-fixed-vector.json"
    ))
    .expect("fixed round vector JSON");
    let expected = vector["expectedPreview"]
        .as_str()
        .expect("expectedPreview")
        .to_owned();
    let expected_display_body = vector["expectedDisplayBody"]
        .as_str()
        .expect("expectedDisplayBody")
        .to_owned();
    let sentinels = [
        vector["unselectedHistorySentinel"].as_str().expect("history sentinel"),
        vector["unselectedOlderRoundAsk"].as_str().expect("older ask sentinel"),
        vector["unselectedOlderRoundAnswer"].as_str().expect("older answer sentinel"),
        "LOCAL-HISTORY-MUST-STAY-OUTSIDE",
        "LOCAL-DRAFT-MUST-STAY-OUTSIDE",
    ];
    let previous_ask = vector["previousAsk"].as_str().expect("previousAsk");
    let previous_answer = vector["previousAnswer"].as_str().expect("previousAnswer");
    let current_text = vector["currentText"].as_str().expect("currentText");
    let derived_preview = format!(
        "Previous round (selected Q&A)\nUser:\n{previous_ask}\nAssistant:\n{previous_answer}\nCurrent message (round 3):\n{current_text}"
    );
    assert_eq!(
        expected, derived_preview,
        "expectedPreview must match independently derived fields"
    );
    assert_eq!(expected.as_bytes().len(), 456, "fixed preview UTF-8 byte length");
    let lf_offsets: Vec<usize> = expected
        .as_bytes()
        .iter()
        .enumerate()
        .filter(|(_, byte)| **byte == b'\n')
        .map(|(offset, _)| offset)
        .collect();
    assert_eq!(
        lf_offsets,
        vec![29, 35, 105, 136, 147, 220, 244, 271, 311, 372, 434],
        "fixed preview LF byte offsets"
    );
    assert_eq!(
        plinth_core::hash::sha256_bytes(expected.as_bytes()),
        "618fa0327d58715a2c653c48cdf778042fd7bee542ec63b89f86f5ed80c59468",
        "fixed preview UTF-8 SHA-256"
    );
    assert!(expected.contains('\n'));
    assert!(!expected.contains('\r'));
    assert!(expected.contains('"'));
    assert!(expected.contains('\\'));
    assert!(expected.contains("\\n"));
    assert!(!expected_display_body.replace("\r\n", "").contains('\n'));
    assert!(expected_display_body.contains("\r\n"));
    assert!(expected_display_body.contains("\\\""));
    assert!(expected_display_body.contains("\\\\"));
    for sentinel in sentinels {
        assert!(!expected.contains(sentinel), "preview must exclude unselected sentinel");
        assert!(!expected_display_body.contains(sentinel), "confirmation display must exclude unselected sentinel");
    }
    assert_ne!(expected_display_body, expected, "confirmation display escapes text differently from the raw message");
    // Show the explicit display-vs-JSON difference: raw LF/quote/backslash in the source/preview
    // text become CRLF visual breaks and escaped characters in the confirmation body; the wire
    // JSON instead contains escaped LF/quote/backslash bytes and no raw LF bytes.

    let (ca, cfg) = super::models::tickets::wire_tls::identity();
    let cfg = Arc::new(cfg);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let session = Arc::new(Session {
        gate: Gate::new(temp.path(), "SyntheticOnly/fixed-round-vector-tls").unwrap(),
        store: MemorySecrets::default(),
        generation: tokio::sync::watch::channel(0).0,
    });
    let req = Save {
        base_url: format!("https://{addr}/team/甲/v1/"),
        model: MODEL.into(),
        api_key: KEY.into(),
        previous_ref: None,
    };
    let profile = session.locked(|v| save(v, req, "q".repeat(43))).unwrap();

    // Independent full confirmation display expectation: header + pre-written body + end marker.
    let expected_display = format!(
        "POST https://{addr}/team/%E7%94%B2/v1/chat/completions\r\n模型 / Model: \"模型/甲-\\\"A\\\"\"\r\n单条文本 / Only this text:\r\n{expected_display_body}\r\n--- 全文结束 / END ---"
    );
    let expected_units: Arc<Vec<u16>> = Arc::new(expected_display.encode_utf16().collect());
    let mut current = None;
    let main = Main::attach(&mut current, "main", "main", 42, || session.clone()).unwrap();
    let owner = main.owner.clone();
    let presented = Arc::new(AtomicUsize::new(0));
    let expected_presenter = expected_units.clone();
    let presented_presenter = presented.clone();
    let host = HostTurns::new(main.clone(), move |owner: usize, units: &[u16], live: Live| {
        let expected = expected_presenter.clone();
        let presented = presented_presenter.clone();
        presenter::confirm_with(owner, units, live, move |owner, doc, live| {
            assert_eq!(owner, 42);
            assert!(live());
            assert_eq!(doc.units.as_slice(), expected.as_slice(), "host confirmation must show the exact fixed vector display");
            let rendered = String::from_utf16(&doc.units).unwrap();
            for sentinel in sentinels {
                assert!(!rendered.contains(sentinel), "confirmation display excludes unselected sentinel");
            }
            presented.fetch_add(1, Ordering::SeqCst);
            Some(doc.units.clone())
        })
    });
    let fixed_vector_version = host.slot_version(&owner).unwrap();
    host.stage_expected(
        &owner,
        Draft { key_ref: profile.key_ref.clone(), text: expected.clone(), expected_version: Some(fixed_vector_version) },
        "fixed-vector-once".into(),
    ).unwrap();

    // Expected exact JSON wire body, distinct from the displayed confirmation text:
    // JSON escapes LF, quotes and backslashes; no raw LF bytes appear in the wire body.
    let expected_wire = serde_json::to_vec(&serde_json::json!({
        "model": MODEL, "stream": false,
        "messages": [{"role": "user", "content": expected}]
    }))
    .unwrap();
    assert!(!expected_wire.is_empty());
    assert!(!expected_wire.contains(&b'\n'), "compact JSON wire bytes contain no raw LF");
    assert!(expected_wire.windows(2).any(|w| w == b"\\n"), "JSON wire bytes contain escaped LF sequence");
    assert!(expected_wire.windows(2).any(|w| w == b"\\\""), "JSON wire bytes contain escaped quote sequence");
    assert!(expected_wire.windows(2).any(|w| w == b"\\\\"), "JSON wire bytes contain escaped backslash sequence");
    let expected_wire_len = expected_wire.len();
    assert_eq!(expected_wire_len, 572, "fixed vector compact JSON body byte length");
    // Independent 572-byte oracle: fixed vector expectedPreview + wire_tls MODEL,
    // compact JSON with default sorted object keys (no preserve_order), UTF-8, no BOM/newline.
    assert_eq!(
        plinth_core::hash::sha256_bytes(&expected_wire),
        "a349d3bc04a78803134a2e278de5ee25923f2e714f411020a386c6316b8bd823",
        "fixed vector compact JSON body SHA-256"
    );
    let wire_text = String::from_utf8(expected_wire.clone()).expect("JSON wire bytes are UTF-8");
    for sentinel in sentinels {
        assert!(!wire_text.contains(sentinel), "JSON wire body excludes unselected sentinel");
    }
    assert_ne!(expected_wire.as_slice(), expected.as_bytes(), "display text and JSON wire encoding differ");
    let parsed: serde_json::Value = serde_json::from_slice(&expected_wire).unwrap();
    assert_eq!(parsed["messages"][0]["content"].as_str().unwrap(), expected, "JSON content round-trips to the raw preview text");
    assert_ne!(
        expected_display, expected,
        "confirmed display includes header/end marker and escaped body; it is not raw wire text"
    );

    super::NEXT_TURN_CA.with(|slot| slot.set(Some(ca)));
    let counts = Arc::new(Counts::default());
    let result = std::thread::scope(|scope| {
        let server_cfg = cfg.clone();
        let server_listener = &listener;
        let original = expected.clone();
        let server_counts = counts.clone();
        let server = scope.spawn(move || {
            let size = receive_one_counted_checked(
                server_listener,
                server_cfg,
                &original,
                expected_wire_len,
                r#"{"choices":[{"message":{"role":"assistant","content":"fixed-vector-received"}}]}"#,
                &server_counts,
            );
            assert_eq!(size, expected_wire_len);
        });
        let reply = host.review(&owner, "fixed-vector-once");
        server.join().unwrap();
        reply
    });
    assert_eq!(result, Ok("fixed-vector-received".into()));
    assert_eq!(presented.load(Ordering::SeqCst), 1);
    assert_eq!(counts.connections.load(Ordering::SeqCst), 1);
    assert_eq!(counts.posts.load(Ordering::SeqCst), 1);
    assert!(host.review(&owner, "fixed-vector-once").is_err());
    assert!(host.cancel(&owner, "fixed-vector-once").is_err());
    no_connections(&listener);
    assert_eq!(counts.connections.load(Ordering::SeqCst), 1);
    assert_eq!(counts.posts.load(Ordering::SeqCst), 1);
}


#[test]
fn round1_parsed_reply_builds_round2_selected_text_cancel_zero_post_then_fresh_ticket_exact_bytes() {
    // Reuses the existing process-private loopback TLS identity and synthetic-only
    // HostTurns/presenter boundary. Round 1's reply is parsed by the real HTTPS
    // response parser and that returned value is used to build the selected round-2 text.
    const ROUND1_TEXT: &str = "第一轮问题";
    const ROUND2_CURRENT: &str = "第二轮正文";
    const ROUND1_REPLY: &str = "第一轮回答\r\n第二行\r第三行\n字面\\r不是回车";
    const ROUND2_REPLY: &str = "第二轮最终回答";
    const A2_FIXED_SHA256: &str = "74f06d63f64a93ae99359344cb313750feb609457e201ecb30f606c09f379ade";
    const A3_FIXED_SHA256: &str = "2de672ca4aca1766704d0577df79a8cf4a8a4d9d618864ff2fefb9fa6ee1c8cf";
    const A5_FIXED_SHA256: &str = "e256b609252bc86662ca7bcc9a4144318a226e5d4eccfef9045b30373180f7e5";
    const FIXED_DISPLAY_ENDPOINT: &str = "https://127.0.0.1:9443/team/%E7%94%B2/v1/chat/completions";
    const A7_FIXED_DISPLAY: &str = "POST https://127.0.0.1:9443/team/%E7%94%B2/v1/chat/completions\r\n模型 / Model: \"模型/甲-\\\"A\\\"\"\r\n单条文本 / Only this text:\r\n第一轮问题\r\n--- 全文结束 / END ---";
    const A8_FIXED_DISPLAY: &str = "POST https://127.0.0.1:9443/team/%E7%94%B2/v1/chat/completions\r\n模型 / Model: \"模型/甲-\\\"A\\\"\"\r\n单条文本 / Only this text:\r\nPrevious round (selected Q&A)\r\nUser:\r\n第一轮问题\r\nAssistant:\r\n第一轮回答\\r\r\n第二行\\r第三行\r\n字面\\\\r不是回车\r\nCurrent message (round 2):\r\n第二轮正文\r\n--- 全文结束 / END ---";
    const A7_FIXED_SHA256: &str = "81a35e83fa961fb0210d834093ed604bf704a8cab8322a08eb86586a7fef6a67";
    const A8_FIXED_SHA256: &str = "c58f405af9b9d34f7a0987d45d4bd70f34d6de845925f96afa0ed23c3e084dc3";
    // Prewritten fixed wire vectors for this existing round1 test only; they pin the
    // reviewed serde_json compact-map serialization configuration for these exact fixed
    // vectors, not a universal JSON protocol requirement.
    const PREWRITTEN_ROUND1_POST: &str = r#"{"messages":[{"content":"第一轮问题","role":"user"}],"model":"模型/甲-\"A\"","stream":false}"#;
    const PREWRITTEN_ROUND2_POST: &str = r#"{"messages":[{"content":"Previous round (selected Q&A)\nUser:\n第一轮问题\nAssistant:\n第一轮回答\r\n第二行\r第三行\n字面\\r不是回车\nCurrent message (round 2):\n第二轮正文","role":"user"}],"model":"模型/甲-\"A\"","stream":false}"#;
    const PREWRITTEN_ROUND1_POST_SHA256: &str = "fc3151c558ec4dbe7e87e975d0ab8fddfae2e5c8629ff7f8db35661dd8f6b705";
    const PREWRITTEN_ROUND2_POST_SHA256: &str = "7f7efb647be29a739eea7869f8013c39dadc0f28fd85befdb0ec10012606431e";
    const TRUNCATION_NOTICES: [&str; 4] = [
        "The service marked this reply as truncated, so it may be incomplete. The text shown is exactly what was returned; nothing was continued automatically.",
        "服务已标记此回复被截断，内容可能不完整。以上文本按返回原文显示，未自动续写。",
        "The previous reply included in this preview was marked as truncated and may be incomplete. Nothing was continued automatically.",
        "本次预览选入的上一轮回复已被标记为截断，内容可能不完整；未自动续写。",
    ];
    assert!(ROUND1_REPLY.contains("\r"));
    assert!(ROUND1_REPLY.contains("\n"));
    // Fixed v163 expectations for the two-round sample; the request wire is still
    // read and decoded by the existing real loopback TLS helper below.
    assert_eq!(ROUND1_TEXT.as_bytes().len(), 15);
    assert_eq!(plinth_core::hash::sha256_bytes(ROUND1_TEXT.as_bytes()), A5_FIXED_SHA256);
    assert_eq!(ROUND1_REPLY.as_bytes().len(), 57);
    assert_eq!(plinth_core::hash::sha256_bytes(ROUND1_REPLY.as_bytes()), A2_FIXED_SHA256);
    fn utf16le_stats(units: &[u16]) -> (usize, usize, String) {
        let mut bytes = Vec::with_capacity(units.len() * 2);
        for unit in units {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        (units.len(), bytes.len(), plinth_core::hash::sha256_bytes(&bytes))
    }
    let fixed_first_units: Vec<u16> = A7_FIXED_DISPLAY.encode_utf16().collect();
    let fixed_second_units: Vec<u16> = A8_FIXED_DISPLAY.encode_utf16().collect();
    let fixed_first_stats = utf16le_stats(&fixed_first_units);
    let fixed_second_stats = utf16le_stats(&fixed_second_units);
    assert_eq!(fixed_first_stats.0, 139);
    assert_eq!(fixed_first_stats.1, 278);
    assert_eq!(fixed_first_stats.2, A7_FIXED_SHA256);
    assert_eq!(fixed_second_stats.0, 254);
    assert_eq!(fixed_second_stats.1, 508);
    assert_eq!(fixed_second_stats.2, A8_FIXED_SHA256);

    let (ca, cfg) = super::models::tickets::wire_tls::identity();
    let cfg = Arc::new(cfg);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let session = Arc::new(Session {
        gate: Gate::new(temp.path(), "SyntheticOnly/round1-reply-round2-selected-tls").unwrap(),
        store: MemorySecrets::default(),
        generation: tokio::sync::watch::channel(0).0,
    });
    let req = Save {
        base_url: format!("https://{addr}/team/甲/v1/"),
        model: MODEL.into(),
        api_key: KEY.into(),
        previous_ref: None,
    };
    let profile = session.locked(|v| save(v, req, "q".repeat(43))).unwrap();

    assert_eq!(addr.ip().to_string(), "127.0.0.1");
    assert_ne!(addr.port(), 0);
    let expected_for_bound_port = |fixed: &str, port: u16| -> String {
        let fixed_line = format!("POST {}\r\n", FIXED_DISPLAY_ENDPOINT);
        assert!(fixed.starts_with(&fixed_line));
        assert_eq!(fixed.matches(&fixed_line).count(), 1);
        assert_eq!(fixed.matches(":9443").count(), 1);
        let bound_line = format!("POST https://127.0.0.1:{port}/team/%E7%94%B2/v1/chat/completions\r\n");
        let derived = fixed.replacen(&fixed_line, &bound_line, 1);
        assert!(derived.starts_with(&bound_line));
        assert_eq!(&derived[bound_line.len()..], &fixed[fixed_line.len()..]);
        derived
    };
    let expected_first_display = expected_for_bound_port(A7_FIXED_DISPLAY, addr.port());
    let expected_second_display = expected_for_bound_port(A8_FIXED_DISPLAY, addr.port());
    let expected_first_units: Arc<Vec<u16>> = Arc::new(expected_first_display.encode_utf16().collect());
    let expected_second_units: Arc<Vec<u16>> = Arc::new(expected_second_display.encode_utf16().collect());
    let expected_first_wire = serde_json::to_vec(&serde_json::json!({
        "model": MODEL, "stream": false,
        "messages": [{"role": "user", "content": ROUND1_TEXT}]
    })).unwrap();
    let first_wire_len = expected_first_wire.len();
    assert_eq!(first_wire_len, 100, "fixed v163 round-1 compact JSON wire length");
    assert!(!expected_first_wire.contains(&b'\r'));
    assert!(!expected_first_wire.contains(&b'\n'));
    // Unchanged receive_one_request compares actual received raw POST bytes to its
    // own runtime-reconstructed expected_body and does not expose those bytes. Pinning
    // this reconstruction to the prewritten fixed vector catches shared serializer,
    // key-order, or escape drift without changing shared helpers or old assertions.
    assert_eq!(expected_first_wire.as_slice(), PREWRITTEN_ROUND1_POST.as_bytes(), "prewritten round1 compact JSON wire bytes");
    assert_eq!(plinth_core::hash::sha256_bytes(&expected_first_wire), PREWRITTEN_ROUND1_POST_SHA256);

    let mut current = None;
    let main = Main::attach(&mut current, "main", "main", 42, || session.clone()).unwrap();
    let owner = main.owner.clone();
    let phase = Arc::new(AtomicUsize::new(0));
    let presented = Arc::new(AtomicUsize::new(0));
    let confirmations: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let expected_first_presenter = expected_first_units.clone();
    let expected_second_presenter = expected_second_units.clone();
    let phase_presenter = phase.clone();
    let presented_presenter = presented.clone();
    let confirmations_presenter = confirmations.clone();
    let host = HostTurns::new(main.clone(), move |owner: usize, units: &[u16], live: Live| {
        let phase = phase_presenter.clone();
        let presented = presented_presenter.clone();
        let confirmations = confirmations_presenter.clone();
        let expected_first = expected_first_presenter.clone();
        let expected_second = expected_second_presenter.clone();
        presenter::confirm_with(owner, units, live, move |owner, doc, live| {
            assert_eq!(owner, 42);
            assert!(live());
            let p = phase.load(Ordering::SeqCst);
            let expected = if p == 0 { expected_first.as_slice() } else { expected_second.as_slice() };
            assert_eq!(doc.units.as_slice(), expected, "explicit confirmation must show the independently written display");
            confirmations.lock().unwrap().push(String::from_utf16(&doc.units).unwrap());
            presented.fetch_add(1, Ordering::SeqCst);
            if p == 1 { None } else { Some(doc.units.clone()) }
        })
    });

    // Round 1: real loopback TLS receiver reads exact POST bytes, returns a JSON reply
    // containing mixed line endings/escaped characters, and the real response parser yields it.
    let round1_version = host.slot_version(&owner).unwrap();
    host.stage_expected(
        &owner,
        Draft { key_ref: profile.key_ref.clone(), text: ROUND1_TEXT.into(), expected_version: Some(round1_version) },
        "round-1".into(),
    ).unwrap();
    let first_reply_json = serde_json::to_string(&serde_json::json!({
        "choices": [{"message": {"role": "assistant", "content": ROUND1_REPLY}, "finish_reason": "length"}]
    })).unwrap();
    super::NEXT_TURN_CA.with(|slot| slot.set(Some(ca.clone())));
    let counts = Arc::new(Counts::default());
    let first_result = std::thread::scope(|scope| {
        let server_cfg = cfg.clone();
        let server_listener = &listener;
        let original = ROUND1_TEXT.to_owned();
        let reply_json = first_reply_json.clone();
        let server_counts = counts.clone();
        let server = scope.spawn(move || {
            let size = receive_one_counted_checked(
                server_listener,
                server_cfg,
                &original,
                first_wire_len,
                &reply_json,
                &server_counts,
            );
            assert_eq!(size, first_wire_len);
        });
        let reply = host.review_reply(&owner, "round-1");
        server.join().unwrap();
        reply
    });
    assert_eq!(
        first_result.as_ref().map(|reply| reply.finish_reason),
        Ok(Some(FinishReason::Length))
    );
    let first_result = first_result.map(|reply| reply.answer);
    assert_eq!(first_result, Ok(ROUND1_REPLY.into()));
    let round1_reply = first_result.unwrap();
    assert_eq!(round1_reply, ROUND1_REPLY);
    assert_eq!(round1_reply.as_bytes(), ROUND1_REPLY.as_bytes());
    assert_eq!(round1_reply.as_bytes().len(), 57);
    assert_eq!(plinth_core::hash::sha256_bytes(round1_reply.as_bytes()), A2_FIXED_SHA256);
    assert_eq!(presented.load(Ordering::SeqCst), 1);
    assert_eq!(confirmations.lock().unwrap().clone(), vec![expected_first_display.clone()]);
    assert_eq!(counts.connections.load(Ordering::SeqCst), 1);
    assert_eq!(counts.posts.load(Ordering::SeqCst), 1);
    assert_eq!(host.review(&owner, "round-1"), Err(STALE));
    assert_eq!(host.cancel(&owner, "round-1"), Err(STALE));
    no_connections(&listener);

    // Build round 2 from the actual parsed reply; expected bytes are independently derived.
    let round2_text = format!(
        "Previous round (selected Q&A)\nUser:\n{ROUND1_TEXT}\nAssistant:\n{round1_reply}\nCurrent message (round 2):\n{ROUND2_CURRENT}"
    );
    let expected_round2_text = format!(
        "Previous round (selected Q&A)\nUser:\n{ROUND1_TEXT}\nAssistant:\n{ROUND1_REPLY}\nCurrent message (round 2):\n{ROUND2_CURRENT}"
    );
    assert_eq!(round2_text.as_bytes(), expected_round2_text.as_bytes());
    assert_eq!(expected_round2_text.as_bytes().len(), 163, "fixed v163 round-2 selected text length");
    assert_eq!(plinth_core::hash::sha256_bytes(expected_round2_text.as_bytes()), A3_FIXED_SHA256);
    assert_eq!(expected_round2_text.as_bytes().iter().filter(|&&b| b == b'\r').count(), 2);
    assert_eq!(expected_round2_text.as_bytes().iter().filter(|&&b| b == b'\n').count(), 8);
    assert_eq!(round2_text.as_bytes().len(), 163);
    assert_eq!(plinth_core::hash::sha256_bytes(round2_text.as_bytes()), A3_FIXED_SHA256);
    for notice in TRUNCATION_NOTICES {
        assert!(!round1_reply.contains(notice), "truncation notice must stay out of the parsed answer");
        assert!(!round2_text.contains(notice), "truncation notice must stay out of the next request");
        assert!(!expected_round2_text.contains(notice));
    }

    // Round 2 confirmation cancelled before handoff. Start a bounded observer on the SAME
    // loopback listener before invoking review; keep it active through the cancel call and
    // return settle; stop and join it before staging the next ticket. Any accepted
    // connection, accept error, or observation deadline is a test failure, never zero.
    let round2_cancel_version = host.slot_version(&owner).unwrap();
    host.stage_expected(
        &owner,
        Draft { key_ref: profile.key_ref.clone(), text: round2_text.clone(), expected_version: Some(round2_cancel_version) },
        "round-2-cancel".into(),
    ).unwrap();
    phase.store(1, Ordering::SeqCst);
    super::NEXT_TURN_CA.with(|slot| slot.set(Some(ca.clone())));
    let cancel_result = std::thread::scope(|scope| {
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let (stop_tx, stop_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let (done_tx, done_rx) = std::sync::mpsc::channel::<Result<(), String>>();
        let observer_counts = counts.clone();
        let observer_listener = &listener;
        let observer = scope.spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(3);
            let _ = ready_tx.send(());
            let result = loop {
                if stop_rx.try_recv().is_ok() {
                    // Drain once after an explicit stop signal so a just-queued connection
                    // is never mistaken for a clean cancellation.
                    break match observer_listener.accept() {
                        Ok((_tcp, _peer)) => {
                            observer_counts.connections.fetch_add(1, Ordering::SeqCst);
                            Err("unexpected loopback connection during cancelled confirmation".to_string())
                        }
                        Err(e) if e.kind() == ErrorKind::WouldBlock => Ok(()),
                        Err(e) => Err(format!("cancel observation accept failed: {:?}", e.kind())),
                    };
                }
                match observer_listener.accept() {
                    Ok((_tcp, _peer)) => {
                        observer_counts.connections.fetch_add(1, Ordering::SeqCst);
                        break Err("unexpected loopback connection during cancelled confirmation".to_string());
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {
                        if Instant::now() >= deadline {
                            break Err("cancel observation deadline exceeded before explicit stop".to_string());
                        }
                        std::thread::yield_now();
                    }
                    Err(e) => {
                        break Err(format!("cancel observation accept failed: {:?}", e.kind()));
                    }
                }
            };
            let _ = done_tx.send(result);
        });
        assert!(ready_rx.recv_timeout(Duration::from_secs(2)).is_ok(),
            "same-listener cancellation observer must be ready before review");
        let cancel_result = host.review(&owner, "round-2-cancel");
        // Bounded settle window after review returns while the active observer still checks
        // the listener; the sleep is only the window, not the zero-connection evidence.
        std::thread::sleep(Duration::from_millis(150));
        let stop_sent = stop_tx.send(()).is_ok();
        let observed = done_rx.recv_timeout(Duration::from_secs(2));
        let joined = observer.join();
        assert!(joined.is_ok(), "cancellation observer thread must not panic");
        assert!(stop_sent, "observer must still be active when explicit stop is sent after settle");
        let observed = observed.expect("observer must acknowledge explicit stop within its bounded window");
        assert_eq!(observed, Ok(()), "cancelled confirmation must not open a loopback connection");
        cancel_result
    });
    assert_eq!(cancel_result, Err(CANCELLED));
    // Supplemental only after the active observer ended and before the next ticket is staged.
    no_connections(&listener);
    assert_eq!(presented.load(Ordering::SeqCst), 2);
    assert_eq!(
        confirmations.lock().unwrap().clone(),
        vec![expected_first_display.clone(), expected_second_display.clone()]
    );
    assert_eq!(counts.connections.load(Ordering::SeqCst), 1);
    assert_eq!(counts.posts.load(Ordering::SeqCst), 1);
    assert_eq!(host.review(&owner, "round-2-cancel"), Err(STALE));
    assert_eq!(host.cancel(&owner, "round-2-cancel"), Err(STALE));

    // Fresh round-2 ticket after cancellation: explicit confirmation again, then one exact POST.
    let round2_reprepared_version = host.slot_version(&owner).unwrap();
    host.stage_expected(
        &owner,
        Draft { key_ref: profile.key_ref.clone(), text: round2_text.clone(), expected_version: Some(round2_reprepared_version) },
        "round-2-reprepared".into(),
    ).unwrap();
    assert_eq!(counts.connections.load(Ordering::SeqCst), 1);
    assert_eq!(counts.posts.load(Ordering::SeqCst), 1);
    assert_eq!(presented.load(Ordering::SeqCst), 2);
    no_connections(&listener);
    let expected_second_wire = serde_json::to_vec(&serde_json::json!({
        "model": MODEL, "stream": false,
        "messages": [{"role": "user", "content": expected_round2_text.as_str()}]
    })).unwrap();
    let second_wire_len = expected_second_wire.len();
    assert_eq!(second_wire_len, 259, "fixed v163 round-2 compact JSON wire length");
    assert!(!expected_second_wire.contains(&b'\r'));
    assert!(!expected_second_wire.contains(&b'\n'));
    // Same runtime-reconstruction bridge for round2; actual received raw-byte equality
    // remains in unchanged receive_one_request.
    assert_eq!(expected_second_wire.as_slice(), PREWRITTEN_ROUND2_POST.as_bytes(), "prewritten round2 compact JSON wire bytes");
    assert_eq!(plinth_core::hash::sha256_bytes(&expected_second_wire), PREWRITTEN_ROUND2_POST_SHA256);
    let second_reply_json = serde_json::to_string(&serde_json::json!({
        "choices": [{"message": {"role": "assistant", "content": ROUND2_REPLY}}]
    })).unwrap();
    phase.store(2, Ordering::SeqCst);
    super::NEXT_TURN_CA.with(|slot| slot.set(Some(ca)));
    let second_result = std::thread::scope(|scope| {
        let server_cfg = cfg.clone();
        let server_listener = &listener;
        let original = expected_round2_text.clone();
        let reply_json = second_reply_json.clone();
        let server_counts = counts.clone();
        let server = scope.spawn(move || {
            let size = receive_one_counted_checked(
                server_listener,
                server_cfg,
                &original,
                second_wire_len,
                &reply_json,
                &server_counts,
            );
            assert_eq!(size, second_wire_len);
        });
        let reply = host.review(&owner, "round-2-reprepared");
        server.join().unwrap();
        reply
    });
    // Post-resend late-connection observation. The expected fresh-ticket request has already
    // been read and answered, and its server thread has joined, before this observer starts
    // on the SAME listener. The observer cannot take the expected request. It continuously
    // accepts nonblocking while the bounded settle window runs, drains queued connections
    // before returning, and reports any accept error or deadline as failure, never zero.
    // counts.connections is accepted loopback connections only; counts.posts is verified
    // complete POST requests only; neither is a connect/dial-attempt count.
    std::thread::scope(|scope| {
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let (stop_tx, stop_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let (done_tx, done_rx) = std::sync::mpsc::channel::<Result<(), String>>();
        let observer_counts = counts.clone();
        let observer_listener = &listener;
        let observer = scope.spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(3);
            let _ = ready_tx.send(());
            let result = loop {
                let stopping = stop_rx.try_recv().is_ok();
                let mut unexpected = false;
                let mut accept_error = None;
                let mut deadline_exceeded = false;
                loop {
                    if Instant::now() >= deadline {
                        deadline_exceeded = true;
                        break;
                    }
                    match observer_listener.accept() {
                        Ok((_tcp, _peer)) => {
                            observer_counts.connections.fetch_add(1, Ordering::SeqCst);
                            unexpected = true;
                        }
                        Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                        Err(e) => {
                            accept_error = Some(format!("post-resend observation accept failed: {:?}", e.kind()));
                            break;
                        }
                    }
                }
                if let Some(error) = accept_error {
                    break Err(error);
                }
                if unexpected {
                    break Err("unexpected loopback connection after fresh-ticket resend".to_string());
                }
                if deadline_exceeded {
                    break Err("post-resend observation deadline exceeded".to_string());
                }
                if stopping {
                    break Ok(());
                }
                std::thread::yield_now();
            };
            let _ = done_tx.send(result);
        });
        assert!(ready_rx.recv_timeout(Duration::from_secs(2)).is_ok(),
            "same-listener post-resend observer must be ready before settle");
        // Bounded settle window after the fresh-ticket resend returned; the sleep is only the
        // observation window, not the zero-connection evidence.
        std::thread::sleep(Duration::from_millis(150));
        let stop_sent = stop_tx.send(()).is_ok();
        let observed = done_rx.recv_timeout(Duration::from_secs(2));
        let joined = observer.join();
        assert!(joined.is_ok(), "post-resend observer thread must not panic");
        assert!(stop_sent, "post-resend observer must still be active when explicit stop is sent after settle");
        let observed = observed.expect("post-resend observer must acknowledge explicit stop within its bounded window");
        assert_eq!(observed, Ok(()), "fresh-ticket resend must not open a late loopback connection during settle");
    });
    assert_eq!(second_result, Ok(ROUND2_REPLY.into()));
    assert_eq!(presented.load(Ordering::SeqCst), 3);
    assert_eq!(
        confirmations.lock().unwrap().clone(),
        vec![
            expected_first_display.clone(),
            expected_second_display.clone(),
            expected_second_display.clone(),
        ]
    );
    assert_eq!(counts.connections.load(Ordering::SeqCst), 2);
    assert_eq!(counts.posts.load(Ordering::SeqCst), 2);
    assert_eq!(host.review(&owner, "round-2-reprepared"), Err(STALE));
    assert_eq!(host.cancel(&owner, "round-2-reprepared"), Err(STALE));
    no_connections(&listener);
    assert_eq!(counts.connections.load(Ordering::SeqCst), 2);
    assert_eq!(counts.posts.load(Ordering::SeqCst), 2);
}
