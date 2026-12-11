//! ModelScope as a download source (issue #80, second stage): the real modelscope.cn shapes
//! (`repo/files` listing with a per-file SHA-256, `master` for `main`, the `/models/…/resolve/…`
//! download address, a token that goes only to the ModelScope origin) against a local fake
//! endpoint — no live network. Fallback order and the digest-mismatch retry ride on the same fake
//! servers the Hugging Face downloader tests use.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{data, sha256_hex, TestServer};
use plinth_runtime::download::source::{
    lookup_file_in_sources, modelscope_list_files, modelscope_lookup_file, modelscope_resolve_url, SourceEndpoint, SourceKind,
    SourceOrder,
};
use plinth_runtime::download::{DownloadRequest, Downloader, DownloaderConfig};
use plinth_runtime::progress::{CollectSink, NullSink};
use plinth_runtime::{Error, Library};

const MIB: usize = 1 << 20;
const MS_TOKEN: &str = "ms_FAKE_token_for_tests";
const HF_TOKEN: &str = "hf_FAKE_token_for_tests";

fn cfg() -> DownloaderConfig {
    let mut c = DownloaderConfig::default();
    c.chunk_size = MIB as u64;
    c.chunk_concurrency = 2;
    c.space_reserve_bytes = 0;
    c.retries_per_endpoint = 1;
    c.retry_backoff = Duration::from_millis(20);
    c.save_interval = Duration::from_millis(30);
    c.progress_interval = Duration::from_millis(15);
    c.http.read_timeout = Duration::from_secs(5);
    c
}

fn library(dir: &tempfile::TempDir) -> Library {
    Library::open(dir.path().join("lib")).unwrap()
}

fn request(repo: &str, file: &str, bytes: &[u8]) -> DownloadRequest {
    let mut r = DownloadRequest::new(repo, file);
    r.expected_sha256 = Some(sha256_hex(bytes));
    r.expected_size = Some(bytes.len() as u64);
    r
}

/// A ModelScope server holding one file, listed and downloadable.
async fn ms_server(repo: &str, file: &str, bytes: Vec<u8>) -> TestServer {
    let srv = TestServer::start().await;
    srv.ms_put(repo, file, bytes.clone());
    srv.put_ms(repo, file, bytes);
    srv
}

#[tokio::test(flavor = "multi_thread")]
async fn the_listing_gives_size_and_sha256_and_maps_main_to_master() {
    let bytes = data(3 * MIB + 7, 41);
    let srv = ms_server("o/r", "sub/model.gguf", bytes.clone()).await;
    let http = cfg().http;

    let files = modelscope_list_files(&http, &srv.url, "o/r", "main").await.unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path, "sub/model.gguf");
    assert_eq!(files[0].size, bytes.len() as u64);
    assert_eq!(files[0].sha256.as_deref(), Some(sha256_hex(&bytes).as_str()));
    // The listing was asked for `master` (ModelScope's branch), never `main`.
    let log = srv.state.log.lock().unwrap().clone();
    let paths: Vec<&str> = log.iter().map(|(p, _)| p.as_str()).collect();
    assert!(paths.iter().any(|p| p.contains("Revision=master")), "{paths:?}");
    assert!(!paths.iter().any(|p| p.contains("Revision=main")), "{paths:?}");

    let found = modelscope_lookup_file(&http, &srv.url, "o/r", "main", "sub/model.gguf").await.unwrap();
    assert_eq!(found.size, bytes.len() as u64);
    assert_eq!(found.sha256.as_deref(), Some(sha256_hex(&bytes).as_str()));
    assert_eq!(found.endpoint, srv.url);

    // The download address keeps the revision as written (`main` resolves there too — verified
    // against the real service), under the `/models/` prefix.
    assert_eq!(
        modelscope_resolve_url(&srv.url, "o/r", "main", "sub/model.gguf").unwrap().as_str(),
        format!("{}/models/o/r/resolve/main/sub/model.gguf", srv.url)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn listing_404_and_500_are_reported_and_the_next_source_takes_over() {
    let bytes = data(2 * MIB + 3, 42);
    let ms = ms_server("o/r", "m.gguf", bytes.clone()).await;
    let hf = TestServer::start().await;
    hf.put("o/r", "m.gguf", bytes.clone());
    let http = cfg().http;

    // A forced API failure on the listing: the lookup still answers (the etag fallback is only for
    // a listing that cannot be read at all — here the fake listing 500s, the HEAD fallback would
    // 404 for a ModelScope address on this server shape, so the multi-source lookup moves on).
    ms.set_mode(|m| m.ms_api_status = Some(500));
    let err = modelscope_lookup_file(&http, &ms.url, "o/r", "main", "m.gguf").await.unwrap_err();
    assert!(err.contains("500") || err.contains("not listed") || err.contains("404") || err.contains("no file size"), "{err}",);

    // A missing repository: the real API's 404 envelope.
    let srv2 = ms_server("o/r", "m.gguf", bytes.clone()).await;
    let err = modelscope_lookup_file(&http, &srv2.url, "nobody/nope", "main", "m.gguf").await.unwrap_err();
    assert!(err.contains("404"), "{err}");

    // Through the source plan, the Hugging Face endpoint answers after ModelScope fails.
    let plan = vec![
        SourceEndpoint { kind: SourceKind::ModelScope, endpoint: ms.url.clone() },
        SourceEndpoint { kind: SourceKind::HuggingFace, endpoint: hf.url.clone() },
    ];
    let (found, kind) = lookup_file_in_sources(&http, &plan, "o/r", "main", "m.gguf").await.unwrap();
    assert_eq!(kind, SourceKind::HuggingFace);
    assert_eq!(found.size, bytes.len() as u64);
    assert_eq!(found.sha256.as_deref(), Some(sha256_hex(&bytes).as_str()));
}

#[tokio::test(flavor = "multi_thread")]
async fn modelscope_first_downloads_through_the_modelscope_address_and_reports_the_source() {
    let bytes = data(3 * MIB + 11, 43);
    let ms = ms_server("o/r", "m.gguf", bytes.clone()).await;
    let hf = TestServer::start().await;
    hf.put("o/r", "m.gguf", bytes.clone());
    let d = tempfile::tempdir().unwrap();
    let mut c = cfg();
    c.endpoints = vec![hf.url.clone()];
    c.modelscope_endpoints = vec![ms.url.clone()];
    c.source_order = SourceOrder::ModelScopeFirst;
    let dl = Downloader::new(library(&d), c, Arc::new(NullSink)).unwrap();
    let out = dl.download(request("o/r", "m.gguf", &bytes)).await.unwrap();
    assert_eq!(out.endpoint.as_deref(), Some(ms.url.as_str()));
    assert_eq!(out.source.as_deref(), Some("modelscope"));
    assert_eq!(std::fs::read(&out.blob).unwrap(), bytes);
    assert!(out.verified);
    // Hugging Face was never asked for a byte.
    assert_eq!(hf.served(), 0, "the configured order put ModelScope first");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dead_modelscope_falls_back_to_hugging_face_keeping_the_source_named() {
    let bytes = data(2 * MIB + 5, 44);
    let ms = ms_server("o/r", "m.gguf", bytes.clone()).await;
    ms.set_mode(|m| m.status = Some(503));
    let hf = TestServer::start().await;
    hf.put("o/r", "m.gguf", bytes.clone());
    let d = tempfile::tempdir().unwrap();
    let mut c = cfg();
    c.endpoints = vec![hf.url.clone()];
    c.modelscope_endpoints = vec![ms.url.clone()];
    c.source_order = SourceOrder::ModelScopeFirst;
    let dl = Downloader::new(library(&d), c, Arc::new(NullSink)).unwrap();
    let out = dl.download(request("o/r", "m.gguf", &bytes)).await.unwrap();
    assert_eq!(out.endpoint.as_deref(), Some(hf.url.as_str()));
    assert_eq!(out.source.as_deref(), Some("huggingface"));
    assert_eq!(std::fs::read(&out.blob).unwrap(), bytes);
    assert!(
        out.failed_endpoints.iter().any(|f| f.starts_with("ModelScope (")),
        "the failed source is named: {:?}",
        out.failed_endpoints
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn modelscope_only_never_falls_back_to_hugging_face() {
    let bytes = data(MIB + 1, 45);
    let ms = ms_server("o/r", "m.gguf", bytes.clone()).await;
    ms.set_mode(|m| m.status = Some(503));
    let hf = TestServer::start().await;
    hf.put("o/r", "m.gguf", bytes.clone());
    let d = tempfile::tempdir().unwrap();
    let mut c = cfg();
    c.endpoints = vec![hf.url.clone()];
    c.modelscope_endpoints = vec![ms.url.clone()];
    c.source_order = SourceOrder::ModelScopeOnly;
    let dl = Downloader::new(library(&d), c, Arc::new(NullSink)).unwrap();
    let err = dl.download(request("o/r", "m.gguf", &bytes)).await.unwrap_err();
    match err {
        Error::AllEndpointsFailed { attempts } => {
            assert_eq!(attempts.len(), 1, "{attempts:?}");
            assert!(attempts[0].starts_with("ModelScope ("), "{attempts:?}");
        }
        other => panic!("unexpected {other:?}"),
    }
    assert_eq!(hf.served(), 0, "ModelScopeOnly must not touch Hugging Face");
    assert_eq!(hf.requests(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_digest_mismatch_retries_once_from_the_next_source_and_names_the_first() {
    // ModelScope serves same-size wrong bytes; Hugging Face serves the file the plan approved.
    let good = data(2 * MIB + 9, 46);
    let bad = data(2 * MIB + 9, 47);
    let ms = ms_server("o/r", "m.gguf", bad).await;
    let hf = TestServer::start().await;
    hf.put("o/r", "m.gguf", good.clone());
    let d = tempfile::tempdir().unwrap();
    let lib = library(&d);
    let mut c = cfg();
    c.endpoints = vec![hf.url.clone()];
    c.modelscope_endpoints = vec![ms.url.clone()];
    c.source_order = SourceOrder::ModelScopeFirst;
    let dl = Downloader::new(lib.clone(), c, Arc::new(NullSink)).unwrap();
    let out = dl.download(request("o/r", "m.gguf", &good)).await.unwrap();
    assert_eq!(out.source.as_deref(), Some("huggingface"));
    assert_eq!(std::fs::read(&out.blob).unwrap(), good);
    assert!(
        out.failed_endpoints.iter().any(|f| f.contains("does not match") && f.contains("ModelScope")),
        "the mismatch retry names the source: {:?}",
        out.failed_endpoints
    );
    // Nothing unverified entered the store from the first source.
    let cas = lib.open_cas().unwrap();
    assert!(cas.has_blob(&sha256_hex(&good), good.len() as u64));
    assert!(!cas.has_blob(&sha256_hex(&data(2 * MIB + 9, 47)), good.len() as u64));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_digest_mismatch_on_every_source_quarantines_and_names_the_source() {
    let good = data(2 * MIB + 13, 48);
    let bad_ms = data(2 * MIB + 13, 49);
    let bad_hf = data(2 * MIB + 13, 50);
    let ms = ms_server("o/r", "m.gguf", bad_ms).await;
    let hf = TestServer::start().await;
    hf.put("o/r", "m.gguf", bad_hf.clone());
    let d = tempfile::tempdir().unwrap();
    let lib = library(&d);
    let mut c = cfg();
    c.endpoints = vec![hf.url.clone()];
    c.modelscope_endpoints = vec![ms.url.clone()];
    c.source_order = SourceOrder::ModelScopeFirst;
    let dl = Downloader::new(lib.clone(), c, Arc::new(NullSink)).unwrap();
    let err = dl.download(request("o/r", "m.gguf", &good)).await.unwrap_err();
    let Error::HashMismatch { expected, actual, quarantined, origin } = err else { panic!("{err:?}") };
    assert_eq!(expected, sha256_hex(&good));
    assert_eq!(actual, sha256_hex(&bad_hf), "the last source's bytes are the ones quarantined, after one retry");
    assert_eq!(origin.as_deref(), Some(format!("Hugging Face ({})", hf.url).as_str()));
    assert_eq!(std::fs::read(&quarantined).unwrap(), bad_hf);
    assert!(lib.open_cas().unwrap().index().blobs.is_empty(), "nothing unverified is stored");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_modelscope_token_goes_only_to_the_modelscope_origin_and_hf_token_never_leaks_there() {
    let bytes = data(2 * MIB + 17, 51);
    let ms = ms_server("o/r", "m.gguf", bytes.clone()).await;
    let hf = TestServer::start().await;
    hf.put("o/r", "m.gguf", bytes.clone());
    let d = tempfile::tempdir().unwrap();
    let mut c = cfg();
    c.endpoints = vec![hf.url.clone()];
    c.modelscope_endpoints = vec![ms.url.clone()];
    c.source_order = SourceOrder::ModelScopeFirst;
    c.http.modelscope_token = Some(MS_TOKEN.to_string());
    c.http.token = Some(HF_TOKEN.to_string());

    // Listing + download against ModelScope carry the ModelScope token, never the Hugging Face one.
    let plan = vec![SourceEndpoint { kind: SourceKind::ModelScope, endpoint: ms.url.clone() }];
    let _ = lookup_file_in_sources(&c.http, &plan, "o/r", "main", "m.gguf").await.unwrap();
    let dl = Downloader::new(library(&d), c, Arc::new(NullSink)).unwrap();
    let out = dl.download(request("o/r", "m.gguf", &bytes)).await.unwrap();
    assert_eq!(out.source.as_deref(), Some("modelscope"));
    let ms_auth = ms.auth_headers();
    assert!(!ms_auth.is_empty());
    assert!(ms_auth.iter().all(|a| a.as_deref() == Some(&format!("Bearer {MS_TOKEN}"))), "ModelScope sees only its own token: {ms_auth:?}");
    assert!(hf.auth_headers().is_empty(), "Hugging Face was not asked");

    // And the Hugging Face token never reaches a ModelScope origin even when ModelScope is the
    // fallback after Hugging Face: with the default order the ModelScope base gets no credentials
    // when only an HF token is saved.
    let d2 = tempfile::tempdir().unwrap();
    let hf2 = TestServer::start().await;
    hf2.set_mode(|m| m.status = Some(503));
    let ms2 = ms_server("o/r", "m.gguf", bytes.clone()).await;
    let mut c2 = cfg();
    c2.endpoints = vec![hf2.url.clone()];
    c2.modelscope_endpoints = vec![ms2.url.clone()];
    c2.source_order = SourceOrder::HuggingFaceFirst;
    c2.http.token = Some(HF_TOKEN.to_string());
    let dl2 = Downloader::new(library(&d2), c2, Arc::new(NullSink)).unwrap();
    let out2 = dl2.download(request("o/r", "m.gguf", &bytes)).await.unwrap();
    assert_eq!(out2.source.as_deref(), Some("modelscope"));
    for (srv, what) in [(&hf2, "hf first"), (&ms2, "modelscope fallback")] {
        let seen = srv.auth_headers();
        for a in &seen {
            assert!(!a.as_ref().is_some_and(|v| v.contains(HF_TOKEN)), "{what} saw the HF token: {a:?}");
            assert!(!a.as_ref().is_some_and(|v| v.contains(MS_TOKEN)), "{what} saw an MS token: {a:?}");
        }
        let _ = what;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_partial_download_resumes_from_the_other_source_after_the_order_changes() {
    // The partial-file state is endpoint-neutral: bytes fetched from ModelScope in one run are
    // resumed in the next, in whatever order the settings then say (here: Hugging Face only).
    let bytes = data(6 * MIB + 3, 53);
    let ms = ms_server("o/r", "m.gguf", bytes.clone()).await;
    ms.set_mode(|m| m.throttle = Some(Duration::from_millis(8)));
    let hf = TestServer::start().await;
    hf.put("o/r", "m.gguf", bytes.clone());
    let d = tempfile::tempdir().unwrap();
    let lib = library(&d);
    let mut c = cfg();
    c.endpoints = vec![hf.url.clone()];
    c.modelscope_endpoints = vec![ms.url.clone()];
    c.source_order = SourceOrder::ModelScopeFirst;
    let sink = Arc::new(CollectSink::default());
    let dl = Downloader::new(lib.clone(), c, sink.clone()).unwrap();
    let h = dl.start(request("o/r", "m.gguf", &bytes)).unwrap();
    for _ in 0..600 {
        if sink.events().iter().any(|e| e.bytes_done >= 2 * MIB as u64) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(120)).await;
    h.abort();
    let _ = h.wait().await;
    drop(dl);

    let mut c2 = cfg();
    c2.endpoints = vec![hf.url.clone()];
    c2.modelscope_endpoints = vec![ms.url.clone()];
    // The order is now the default: Hugging Face only. The ModelScope bytes already on disk stay.
    let dl2 = Downloader::new(lib.clone(), c2, Arc::new(NullSink)).unwrap();
    let out = dl2.download(request("o/r", "m.gguf", &bytes)).await.unwrap();
    assert!(out.resumed_bytes >= MIB as u64, "resumed {}", out.resumed_bytes);
    assert_eq!(out.source.as_deref(), Some("huggingface"));
    assert_eq!(std::fs::read(&out.blob).unwrap(), bytes);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_default_order_never_touches_modelscope() {
    let bytes = data(2 * MIB + 19, 52);
    let ms = ms_server("o/r", "m.gguf", bytes.clone()).await;
    let hf = TestServer::start().await;
    hf.put("o/r", "m.gguf", bytes.clone());
    let d = tempfile::tempdir().unwrap();
    let mut c = cfg();
    c.endpoints = vec![hf.url.clone()];
    c.modelscope_endpoints = vec![ms.url.clone()];
    // source_order left at the default (Hugging Face only).
    let dl = Downloader::new(library(&d), c, Arc::new(NullSink)).unwrap();
    let out = dl.download(request("o/r", "m.gguf", &bytes)).await.unwrap();
    assert_eq!(out.source.as_deref(), Some("huggingface"));
    assert_eq!(ms.requests(), 0, "the default order must not consult ModelScope at all");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plan_selected_source_is_tried_first_even_when_the_settings_point_the_other_way() {
    let bytes = data(2 * MIB + 9, 45);
    let ms = ms_server("o/r", "m.gguf", bytes.clone()).await;
    let hf = TestServer::start().await;
    hf.put("o/r", "m.gguf", bytes.clone());
    let d = tempfile::tempdir().unwrap();
    let mut c = cfg();
    c.endpoints = vec![hf.url.clone()];
    c.modelscope_endpoints = vec![ms.url.clone()];
    // The settings prefer Hugging Face, but the plan for this file chose ModelScope only after
    // matching this exact digest there. The chosen source must be the one tried first.
    c.source_order = SourceOrder::HuggingFaceFirst;
    let dl = Downloader::new(library(&d), c, Arc::new(NullSink)).unwrap();
    let mut r = request("o/r", "m.gguf", &bytes);
    r.preferred_source = Some(SourceKind::ModelScope);
    let out = dl.download(r).await.unwrap();
    assert_eq!(out.endpoint.as_deref(), Some(ms.url.as_str()));
    assert_eq!(out.source.as_deref(), Some("modelscope"));
    assert_eq!(hf.served(), 0, "the plan's source was tried first and succeeded");

    // And the other way: a ModelScope-first setting with Hugging Face chosen for the file.
    let d2 = tempfile::tempdir().unwrap();
    let mut c2 = cfg();
    c2.endpoints = vec![hf.url.clone()];
    c2.modelscope_endpoints = vec![ms.url.clone()];
    c2.source_order = SourceOrder::ModelScopeFirst;
    let dl2 = Downloader::new(library(&d2), c2, Arc::new(NullSink)).unwrap();
    let mut r2 = request("o/r", "m.gguf", &bytes);
    r2.preferred_source = Some(SourceKind::HuggingFace);
    let out2 = dl2.download(r2).await.unwrap();
    assert_eq!(out2.endpoint.as_deref(), Some(hf.url.as_str()));
    assert_eq!(out2.source.as_deref(), Some("huggingface"));
}
