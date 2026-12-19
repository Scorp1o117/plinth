//! Real gateway, separate loopback stand-ins for the two audio processes. Engine validation
//! belongs to plinth-audio-host. Here the wire contract is that even invalid inputs arrive intact.
use axum::{
    body::Bytes,
    http::{HeaderMap, StatusCode, Uri},
    response::IntoResponse,
    routing::post,
    Router,
};
use plinth_engines::{
    gateway::{ActiveBackend, Gateway, GatewayConfig, SecurityConfig},
    instances::{InstanceRegistry, InstanceStore},
    library::Library,
    port::PortRegistry,
};
use std::{sync::Arc, time::Duration};
use tokio::net::TcpListener;

const ASR: &str = "/v1/audio/transcriptions";
const TTS: &str = "/v1/audio/speech";
const FORM: &str = "multipart/form-data; boundary=x503";
const FILE: &[u8] = b"--x503\r\nContent-Disposition: form-data; name=\"file\"; filename=\"test.wav\"\r\n\r\nRIFF\x00\xff\r\n--x503--\r\n";
const SPEECH: &[u8] = br#"{ "input":"private phrase", "model":"my alias", "voice":"A" }"#;
const WAV: &[u8] = b"RIFF\x00\xffWAVE";
const WRONG: &[u8] = br#"{"input":"test","model":"wrong"}"#;

async fn serve(app: Router) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    port
}

async fn speech(uri: Uri, headers: HeaderMap, bytes: Bytes) -> axum::response::Response {
    assert!(uri.query().is_none());
    for h in ["authorization", "cookie", "x-api-key", "origin"] {
        assert!(!headers.contains_key(h));
    }
    assert_eq!(headers["content-type"], "application/json");
    match bytes.as_ref() {
        WRONG => (StatusCode::BAD_REQUEST, "unknown model").into_response(),
        b"busy" => (
            StatusCode::TOO_MANY_REQUESTS,
            [("retry-after", "3")],
            "busy",
        )
            .into_response(),
        SPEECH | br#"{"input":"default"}"# => {
            ([("content-type", "audio/wav")], WAV).into_response()
        }
        _ => panic!("unexpected request"),
    }
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap()
}

fn config() -> GatewayConfig {
    GatewayConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    }
}

#[tokio::test]
async fn independent_audio_hosts_preserve_bodies_in_both_gateway_modes() {
    let tmp = tempfile::tempdir().unwrap();
    let log = tmp.path().join("access.jsonl");
    let gw = Gateway::start(GatewayConfig {
        access_log: Some(log.clone()),
        ..config()
    })
    .await
    .unwrap();
    let base = format!("http://{}", gw.addr());
    let c = client();
    let asr = serve(Router::new().route(
        ASR,
        post(|h: HeaderMap, b: Bytes| async move {
            assert_eq!(h["content-type"], FORM);
            assert_eq!(b.as_ref(), FILE);
            (
                [("content-type", "application/json")],
                r#"{"text":"private transcript"}"#,
            )
        }),
    ))
    .await;
    let tts = serve(Router::new().route(TTS, post(speech))).await;
    let text =
        serve(Router::new().route("/v1/chat/completions", post(|| async { "text only" }))).await;
    gw.set_backend(Some(ActiveBackend {
        port: text,
        alias: "default".into(),
        native_messages: false,
        engine: None,
    }));
    let say = |b: &'static [u8]| {
        c.post(format!("{base}{TTS}?ignored=private"))
            .header("content-type", "application/json")
            .bearer_auth("discard")
            .header("cookie", "session=discard")
            .header("x-api-key", "discard")
            .header("origin", "http://localhost")
            .body(b)
    };
    assert_eq!(say(SPEECH).send().await.unwrap().status(), 404);
    gw.set_audio_hosts(Some(asr), None).unwrap();
    assert_eq!(say(SPEECH).send().await.unwrap().status(), 503);
    gw.set_audio_hosts(None, Some(tts)).unwrap();
    assert_eq!(
        c.post(format!("{base}{ASR}"))
            .send()
            .await
            .unwrap()
            .status(),
        503
    );
    gw.set_audio_hosts(Some(asr), Some(tts)).unwrap();
    assert!(gw.set_audio_hosts(Some(0), None).is_err());
    assert!(gw.set_audio_hosts(None, Some(gw.addr().port())).is_err());
    assert_eq!(
        c.post(format!("{base}/v1/chat/completions"))
            .body("{}")
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap(),
        "text only"
    );
    for multi in [false, true] {
        if multi {
            let store = InstanceStore::new(&Library::new(tmp.path().join("lib")));
            gw.set_registry(Some(InstanceRegistry::new(
                store,
                Arc::new(PortRegistry::new()),
            )));
        }
        let (a, b) = tokio::join!(
            c.post(format!("{base}{ASR}"))
                .header("content-type", FORM)
                .body(FILE)
                .send(),
            say(SPEECH).send()
        );
        let (a, b) = (a.unwrap(), b.unwrap());
        assert_eq!(a.headers()["content-type"], "application/json");
        assert_eq!(a.text().await.unwrap(), r#"{"text":"private transcript"}"#);
        assert_eq!(b.headers()["content-type"], "audio/wav");
        assert_eq!(b.headers()["cache-control"], "no-store");
        assert_eq!(b.bytes().await.unwrap().as_ref(), WAV);
        let bad = say(WRONG).send().await.unwrap();
        assert_eq!(bad.status(), 400);
        assert_eq!(bad.text().await.unwrap(), "unknown model");
        let busy = say(b"busy").send().await.unwrap();
        assert_eq!(busy.status(), 429);
        assert_eq!(busy.headers()["retry-after"], "3");
        assert_eq!(
            say(br#"{"input":"default"}"#)
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
        assert_eq!(
            c.get(format!("{base}{ASR}")).send().await.unwrap().status(),
            404
        );
        assert_eq!(
            c.post(format!("{base}/i/default{TTS}"))
                .send()
                .await
                .unwrap()
                .status(),
            404
        );
        assert_eq!(
            c.get(format!("{base}/health"))
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
    }
    gw.set_audio_hosts(None, None).unwrap();
    assert_eq!(say(SPEECH).send().await.unwrap().status(), 404);
    gw.shutdown().await;
    let lines = std::fs::read_to_string(log).unwrap();
    assert!(lines.contains(ASR) && lines.contains(TTS));
    for s in ["private", "my alias", "discard", "test.wav"] {
        assert!(!lines.contains(s));
    }
}

#[tokio::test]
async fn audio_uses_normal_gateway_guards_and_never_follows_redirects() {
    let gw = Gateway::start(GatewayConfig {
        security: SecurityConfig {
            max_body_bytes: 128,
            ..Default::default()
        },
        ..config()
    })
    .await
    .unwrap();
    let c = client();
    let url = format!("http://{}{TTS}", gw.addr());
    let tts = serve(Router::new().route(TTS, post(speech))).await;
    gw.set_audio_hosts(None, Some(tts)).unwrap();
    let send = || {
        c.post(&url)
            .header("content-type", "application/json")
            .body(SPEECH)
    };
    assert_eq!(
        send()
            .header("host", "foreign.invalid")
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        send()
            .header("origin", "https://foreign.invalid")
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        send().body(vec![0; 129]).send().await.unwrap().status(),
        413
    );
    let chunks = futures_util::stream::iter([Ok::<_, std::io::Error>(vec![0; 129])]);
    assert_eq!(
        send()
            .body(reqwest::Body::wrap_stream(chunks))
            .send()
            .await
            .unwrap()
            .status(),
        413
    );
    let key = format!("test-{}", gw.addr().port());
    gw.set_security(SecurityConfig::remote_with_key(&key))
        .unwrap();
    assert_eq!(send().send().await.unwrap().status(), 401);
    assert_eq!(send().bearer_auth(&key).send().await.unwrap().status(), 200);
    let redirect = serve(Router::new().route(
        TTS,
        post(move || async move {
            (
                StatusCode::TEMPORARY_REDIRECT,
                [("location", format!("http://127.0.0.1:{tts}{TTS}"))],
            )
        }),
    ))
    .await;
    gw.set_audio_hosts(None, Some(redirect)).unwrap();
    assert_eq!(send().bearer_auth(&key).send().await.unwrap().status(), 502);
    let reset = TcpListener::bind("127.0.0.1:0").await.unwrap();
    gw.set_audio_hosts(None, Some(reset.local_addr().unwrap().port()))
        .unwrap();
    let close = tokio::spawn(async move {
        drop(reset.accept().await.unwrap());
    });
    assert_eq!(send().bearer_auth(&key).send().await.unwrap().status(), 502);
    close.await.unwrap();
    gw.set_audio_hosts(None, Some(tts)).unwrap();
    assert_eq!(send().bearer_auth(&key).send().await.unwrap().status(), 200);
    gw.shutdown().await;
}

#[tokio::test]
async fn detaching_during_upload_does_not_send_to_the_old_port() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let gw = Gateway::start(config()).await.unwrap();
    let port = serve(Router::new().route(TTS, post(speech))).await;
    gw.set_audio_hosts(None, Some(port)).unwrap();
    // Hold back the body until the gateway has admitted this upload.
    let mut upload = tokio::net::TcpStream::connect(gw.addr()).await.unwrap();
    let headers = format!(
        "POST {TTS} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        gw.addr(), SPEECH.len()
    );
    upload.write_all(headers.as_bytes()).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while gw.activity().in_flight == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    gw.set_audio_hosts(None, None).unwrap();
    upload.write_all(SPEECH).await.unwrap();
    let mut response = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), upload.read_to_end(&mut response))
        .await
        .unwrap()
        .unwrap();
    assert!(
        response.starts_with(b"HTTP/1.1 503"),
        "{}",
        String::from_utf8_lossy(&response)
    );
    gw.shutdown().await;
}
