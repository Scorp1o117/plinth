//! In-memory test identity, ephemeral loopback sockets and no external fixtures.
use super::super::super::super::super::{remove, KeyRef};
use super::super::tests::{fixture, NEXT_CA};
use super::{Tickets, Window, CANCELLED, STALE};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use std::io::{ErrorKind, Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::time::{Duration, Instant};

const KEY: &str = "synthetic-list-loopback-only";
const WAIT: Duration = Duration::from_secs(8);

fn empty(listener: &TcpListener) {
    assert_eq!(listener.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
}

fn serve(listener: &TcpListener, config: Arc<rustls::ServerConfig>, reply: &str) {
    let deadline = Instant::now() + WAIT;
    let (socket, peer) = loop {
        match listener.accept() {
            Ok(pair) => break pair,
            Err(e) if e.kind() == ErrorKind::WouldBlock && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(e) => panic!("expected a loopback connection: {:?}", e.kind()),
        }
    };
    assert!(peer.ip().is_loopback());
    socket.set_nonblocking(false).unwrap();
    socket.set_read_timeout(Some(WAIT)).unwrap();
    socket.set_write_timeout(Some(WAIT)).unwrap();
    let mut tls = rustls::StreamOwned::new(rustls::ServerConnection::new(config).unwrap(), socket);
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        assert!(head.len() < 16384);
        let mut byte = [0];
        tls.read_exact(&mut byte).unwrap();
        head.push(byte[0]);
    }
    let mut lines = std::str::from_utf8(&head).unwrap().lines();
    assert!(lines.next() == Some("GET /team/%E7%94%B2/v1/models HTTP/1.1"));
    let fields: Vec<_> = lines
        .filter(|s| !s.is_empty())
        .map(|s| s.split_once(':').unwrap())
        .collect();
    let header = |name: &str| {
        let mut matches = fields.iter().filter(|(k, _)| k.eq_ignore_ascii_case(name));
        let value = matches.next().map(|(_, value)| value.trim());
        assert!(matches.next().is_none());
        value
    };
    let authority = listener.local_addr().unwrap().to_string();
    assert!(header("host") == Some(authority.as_str()));
    assert!(header("authorization") == Some(format!("Bearer {KEY}").as_str()));
    assert!(header("transfer-encoding").is_none());
    assert!(matches!(header("content-length"), None | Some("0")));
    tls.write_all(reply.as_bytes()).unwrap();
    tls.flush().unwrap();
    // Check for unframed body bytes or a pipelined second request before EOF.
    assert!(match tls.read(&mut [0]) {
        Ok(n) => n == 0,
        Err(e) => matches!(
            e.kind(),
            ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset
        ),
    });
}

// Only the test certificate envelope is fixed. rustls generates the seed and
// signs the certificate. No private key, file or system trust store is shared.
pub(crate) fn identity() -> (reqwest::Certificate, rustls::ServerConfig) {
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

    drop(super::super::builder()); // Initialize the same TLS provider as the client.
    let provider = rustls::crypto::CryptoProvider::get_default()
        .unwrap()
        .clone();
    // RFC 8410 Ed25519 PKCS#8 header followed by a fresh 32-byte seed.
    let mut pkcs8 = vec![0x30, 46, 2, 1, 0, 0x30, 5, 6, 3, 43, 101, 112, 4, 34, 4, 32];
    let start = pkcs8.len();
    pkcs8.resize(start + 32, 0);
    provider.secure_random.fill(&mut pkcs8[start..]).unwrap();
    let key = PrivatePkcs8KeyDer::from(pkcs8);
    let signing = rustls::crypto::ring::sign::any_eddsa_type(&key).unwrap();
    let algorithm = b"\x30\x05\x06\x03\x2b\x65\x70";
    let name = b"\x30\x0c\x31\x0a\x30\x08\x06\x03\x55\x04\x03\x0c\x01T";
    let validity = b"\x30\x20\x17\x0d200101000000Z\x18\x0f21000101000000Z";
    // X.509 v3, serial 1, one subjectAltName containing only IP 127.0.0.1.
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
    let ca = reqwest::Certificate::from_der(&der).unwrap();
    let cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![CertificateDer::from(der)], key.into())
        .unwrap();
    (ca, cfg)
}

#[test]
fn reviewed_listing_over_private_tls() {
    let (ca, cfg) = identity();
    let cfg = Arc::new(cfg);
    let sink = TcpListener::bind("127.0.0.1:0").unwrap();
    sink.set_nonblocking(true).unwrap();
    for case in ["deny", "revoke", "ok", "redirect"] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        fixture(
            &format!("https://{addr}/team/甲/v1/"),
            KEY,
            |session, key_ref| {
                let owner = Window::main("main", 42).unwrap();
                let calls = std::sync::atomic::AtomicUsize::new(0);
                let present = |_: usize, doc: &[u16], live: &dyn Fn() -> bool| {
                    assert!(live());
                    assert_eq!(calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst), 0);
                    let text = String::from_utf16(doc).unwrap();
                    assert!(
                        text.lines().next()
                            == Some(
                                format!("GET https://{addr}/team/%E7%94%B2/v1/models").as_str()
                            )
                    );
                    assert!(!text.contains(KEY));
                    if case == "revoke" {
                        session
                            .locked(|store| {
                                remove(
                                    store,
                                    KeyRef {
                                        key_ref: key_ref.into(),
                                    },
                                )
                            })
                            .unwrap();
                    }
                    (case != "deny").then(|| doc.to_vec())
                };
                let tickets = Tickets::new(&owner, session, &present);
                tickets.stage(&owner, key_ref, "single".into()).unwrap();
                NEXT_CA.set(Some(ca.clone()));
                let result = std::thread::scope(|scope| {
                    if matches!(case, "ok" | "redirect") {
                        let body = r#"{"data":[{"id":"sample","extra":"discard"}]}"#;
                        let reply = if case == "ok" {
                            format!("HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len())
                        } else {
                            format!("HTTP/1.1 307 Temporary Redirect\r\nLocation: https://{}/other\r\nConnection: close\r\nContent-Length: 0\r\n\r\n", sink.local_addr().unwrap())
                        };
                        let server = &listener;
                        let config = cfg.clone();
                        scope.spawn(move || serve(server, config, &reply));
                    }
                    tickets.review(&owner, "single")
                });
                NEXT_CA.take();
                match case {
                    "deny" => assert_eq!(result, Err(CANCELLED)),
                    "revoke" => assert_eq!(result, Err(STALE)),
                    "ok" => assert_eq!(
                        result.unwrap(),
                        serde_json::json!({"data":[{"id":"sample"}]})
                    ),
                    _ => assert_eq!(result, Err(super::super::FAILED)),
                }
                assert_eq!(tickets.review(&owner, "single"), Err(STALE));
                assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
                empty(&listener);
                empty(&sink);
                eprintln!(
                    "verified {case}: GETs={}, body=0, replay=0, redirect target=0",
                    u8::from(matches!(case, "ok" | "redirect"))
                );
            },
        );
    }
}
