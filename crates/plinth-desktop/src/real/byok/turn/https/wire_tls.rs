//! Opt in only in a network-isolated sandbox. PLINTH_BYOK_TEST_TLS_DIR must
//! contain disposable ca.pem, leaf.pem and leaf.key for IP SAN 127.0.0.1.
use super::super::super::{gate::Gate, remove, save, Draft, KeyRef, Save, STALE};
use super::super::{Bridge, Session, CANCELLED};
use plinth_runtime::secrets::MemorySecrets;
use rustls::pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer};
use std::io::{ErrorKind, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const KEY: &str = "synthetic-byok-loopback-only";
const MODEL: &str = "模型/甲-\"A\"";
const TIMEOUT: Duration = Duration::from_secs(8);

fn no_connections(listener: &TcpListener) {
    assert_eq!(listener.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
}

fn receive_one(listener: &TcpListener, cfg: Arc<rustls::ServerConfig>, original: &str) {
    let deadline = Instant::now() + TIMEOUT;
    let (tcp, peer) = loop {
        match listener.accept() {
            Ok(pair) => break pair,
            Err(e) if e.kind() == ErrorKind::WouldBlock && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(e) => panic!("expected one loopback connection: {:?}", e.kind()),
        }
    };
    assert!(peer.ip().is_loopback());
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
    let request: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert!(
        request
            == serde_json::json!({
                "model": MODEL, "stream": false,
                "messages": [{"role":"user", "content":original}]
            }),
        "unexpected request body"
    );
    let reply = r#"{"choices":[{"message":{"role":"assistant","content":"received"}}]}"#;
    write!(
        tls,
        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{reply}",
        reply.len()
    )
    .unwrap();
    tls.flush().unwrap();
    // No second request on this connection, including pipelined bytes.
    assert!(match tls.read(&mut [0]) {
        Ok(n) => n == 0,
        Err(e) => matches!(e.kind(), ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset),
    });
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
