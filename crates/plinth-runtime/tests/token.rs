//! The Hugging Face token goes to the official origin only. Local servers stand in for mirrors.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{data, sha256_hex, TestServer};
use plinth_runtime::download::remote::{head_url, HttpConfig};
use plinth_runtime::download::{lookup_file, DownloadRequest, Downloader, DownloaderConfig};
use plinth_runtime::progress::NullSink;
use plinth_runtime::Library;

const FAKE: &str = "hf_FAKE_token_for_tests";
const MIB: usize = 1 << 20;

fn cfg(endpoints: &[&str], origins: &[&str]) -> DownloaderConfig {
    let mut c = DownloaderConfig::default();
    c.endpoints = endpoints.iter().map(|s| s.to_string()).collect();
    c.chunk_size = MIB as u64;
    c.chunk_concurrency = 2;
    c.space_reserve_bytes = 0;
    c.retries_per_endpoint = 1;
    c.retry_backoff = Duration::from_millis(20);
    c.http.read_timeout = Duration::from_secs(5);
    c.http.token = Some(FAKE.to_string());
    c.http.token_origins = origins.iter().map(|s| s.to_string()).collect();
    c
}

fn library(dir: &tempfile::TempDir) -> Library {
    Library::open(dir.path().join("lib")).unwrap()
}

fn bearer() -> Option<String> {
    Some(format!("Bearer {FAKE}"))
}

fn none_leaked(srv: &TestServer, what: &str) {
    let seen = srv.auth_headers();
    assert!(!seen.is_empty(), "{what}: the server saw no request");
    assert!(seen.iter().all(|a| a.is_none()), "{what}: a request carried credentials: {seen:?}");
}

/// Default origins (the real Hugging Face only): a mirror that is first in the list and a second
/// fallback host never see the token, for the size probe, the download and the lookup.
#[tokio::test(flavor = "multi_thread")]
async fn mirrors_get_no_token_for_probe_download_and_fallback() {
    let first = TestServer::start().await;
    let second = TestServer::start().await;
    let bytes = data(2 * MIB + 5, 7);
    first.put("o/r", "m.bin", bytes.clone());
    second.put("o/r", "m.bin", bytes.clone());
    // The first mirror fails every request, so the download falls back to the second one.
    first.set_mode(|m| m.status = Some(503));
    let d = tempfile::tempdir().unwrap();
    let c = cfg(&[&first.url, &second.url], &["https://huggingface.co"]);

    // lookup (paths-info, then HEAD)
    let found = lookup_file(&c.http, &c.endpoints, "o/r", "main", "m.bin").await.unwrap();
    assert_eq!(found.endpoint, second.url);
    none_leaked(&first, "lookup/first");
    none_leaked(&second, "lookup/second");

    // probe (no expected size) + download + fallback
    let dl = Downloader::new(library(&d), c, Arc::new(NullSink)).unwrap();
    let mut req = DownloadRequest::new("o/r", "m.bin");
    req.expected_sha256 = Some(sha256_hex(&bytes));
    let out = dl.download(req).await.unwrap();
    assert_eq!(out.endpoint.as_deref(), Some(second.url.as_str()));
    assert!(second.requests() > 2);
    none_leaked(&first, "download/first");
    none_leaked(&second, "download/second");

    // head_url
    let h = head_url(&dl_http(), &format!("{}/o/r/resolve/main/m.bin", second.url)).await.unwrap();
    assert_eq!(h.size, Some(bytes.len() as u64));
    none_leaked(&second, "head_url");
}

fn dl_http() -> HttpConfig {
    HttpConfig { token: Some(FAKE.into()), ..HttpConfig::default() }
}

/// The official origin (stood in by one local server) gets the token on every kind of request;
/// a mirror and the target of a cross-origin redirect get none.
#[tokio::test(flavor = "multi_thread")]
async fn only_the_official_origin_gets_the_token_and_redirects_drop_it() {
    let official = TestServer::start().await;
    let mirror = TestServer::start().await;
    let cdn = TestServer::start().await;
    let bytes = data(2 * MIB + 9, 9);
    official.put("o/r", "m.bin", bytes.clone());
    mirror.put("o/r", "m.bin", bytes.clone());
    cdn.put("o/r", "m.bin", bytes.clone());
    let d = tempfile::tempdir().unwrap();
    let origins = [official.url.as_str()];

    // Probe and lookup against the official origin carry the token.
    let c = cfg(&[&official.url], &origins);
    let found = lookup_file(&c.http, &c.endpoints, "o/r", "main", "m.bin").await.unwrap();
    assert_eq!(found.size, bytes.len() as u64);
    assert!(official.auth_headers().iter().all(|a| *a == bearer()), "{:?}", official.auth_headers());
    let h = head_url(&HttpConfig { token_origins: origins.iter().map(|s| s.to_string()).collect(), ..dl_http() }, &format!("{}/o/r/resolve/main/m.bin", official.url))
        .await
        .unwrap();
    assert_eq!(h.size, Some(bytes.len() as u64));

    // The official origin redirects the file to the CDN (another port): the CDN gets no token.
    official.redirect("/o/r/resolve/main/m.bin", &format!("{}/o/r/resolve/main/m.bin", cdn.url));
    let dl = Downloader::new(library(&d), cfg(&[&official.url], &origins), Arc::new(NullSink)).unwrap();
    let mut req = DownloadRequest::new("o/r", "m.bin");
    req.expected_sha256 = Some(sha256_hex(&bytes));
    let out = dl.download(req).await.unwrap();
    assert_eq!(out.size, bytes.len() as u64);
    let official_file: Vec<_> = official.state.auth_log.lock().unwrap().iter().filter(|(p, _)| p.ends_with("m.bin")).cloned().collect();
    assert!(!official_file.is_empty());
    assert!(official_file.iter().all(|(_, a)| *a == bearer()), "the official origin should get the token: {official_file:?}");
    none_leaked(&cdn, "cross-origin redirect target");

    // A mirror listed first and the official origin second: only the official one is authorized.
    let d2 = tempfile::tempdir().unwrap();
    mirror.set_mode(|m| m.status = Some(500));
    official.state.redirects.lock().unwrap().clear();
    let dl = Downloader::new(library(&d2), cfg(&[&mirror.url, &official.url], &origins), Arc::new(NullSink)).unwrap();
    let mut req = DownloadRequest::new("o/r", "m.bin");
    req.expected_sha256 = Some(sha256_hex(&bytes));
    let out = dl.download(req).await.unwrap();
    assert_eq!(out.endpoint.as_deref(), Some(official.url.as_str()));
    none_leaked(&mirror, "mirror before the official origin");
}

/// A token that cannot be a header value is refused when the client is built.
#[tokio::test]
async fn an_unusable_token_is_an_error() {
    let mut c = cfg(&["http://127.0.0.1:9"], &[]);
    c.http.token = Some("bad\ntoken".into());
    let d = tempfile::tempdir().unwrap();
    assert!(Downloader::new(library(&d), c, Arc::new(NullSink)).is_err());
}
