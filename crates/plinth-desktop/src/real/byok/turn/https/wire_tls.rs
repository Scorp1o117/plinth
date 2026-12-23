//! Opt in only in a network-isolated sandbox. PLINTH_BYOK_TEST_TLS_DIR must
//! contain disposable ca.pem, leaf.pem and leaf.key for IP SAN 127.0.0.1.
use super::super::super::{gate::Gate, remove, save, Draft, KeyRef, Save, STALE};
use super::super::{presenter, Bridge, HostTurns, Live, Main, Session, CANCELLED};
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
    assert!((65536..=1024 * 1024).contains(&size));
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
    let (mut tls, size) = receive_one_request(listener, cfg, original, counts);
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
    let (tls, size) = receive_one_request(listener, cfg, original, counts);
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
    let (mut tls, size) = receive_one_request(listener, cfg, original, counts);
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
    assert!(response.ends_with(full_body.as_bytes()));
    tls.write_all(response.as_bytes()).expect("truncated HTTP 200 response must be written completely");
    tls.flush().expect("truncated HTTP 200 response must flush before disconnect");
    drop(tls);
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
        };
        let id = bridge.stage(draft, ticket.into()).unwrap();
        bridge.take(&id).unwrap()
    };
    let cancelled = take("cancel").dispatch(client.clone(), |doc| {
        assert!(doc.units == expected);
        assert!(!bridge.cancel("cancel").unwrap());
        Some(expected.clone())
    });
    assert_eq!(cancelled, Err(CANCELLED));
    no_connections(&listener);

    let turn = take("once");
    std::thread::scope(|scope| {
        let server = scope.spawn(|| receive_one(&listener, Arc::new(cfg), &text));
        let reply = turn.dispatch(client.clone(), |doc| {
            assert!(doc.units == expected);
            assert!(bridge.take("once").is_err());
            Some(expected.clone())
        });
        server.join().unwrap();
        assert_eq!(reply, Ok("received".into()));
    });
    assert!(bridge.take("once").is_err());
    no_connections(&listener);
    let revoked = take("revoke").dispatch(client, |doc| {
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
            Draft { key_ref: profile.key_ref.clone(), text: summary.clone() },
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
        Draft { key_ref: profile.key_ref.clone(), text: edited.clone() },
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
        Draft { key_ref: profile.key_ref.clone(), text: edited.clone() },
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
        Draft { key_ref: profile.key_ref.clone(), text: edited.clone() },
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
            Draft { key_ref: profile.key_ref.clone(), text: edited.clone() },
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
