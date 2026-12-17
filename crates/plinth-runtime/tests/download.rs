//! Downloader behaviour against a local fault-injecting server. No internet needed.

mod common;

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use common::{data, sha256_hex, TestServer};
use plinth_runtime::download::{lookup_file, DownloadRequest, Downloader, DownloaderConfig};
use plinth_runtime::progress::{CollectSink, NullSink, TaskState};
use plinth_runtime::{DownloadPlacement, Error, Library};

const MIB: usize = 1 << 20;

fn cfg(endpoints: &[&str]) -> DownloaderConfig {
    let mut c = DownloaderConfig::default();
    c.endpoints = endpoints.iter().map(|s| s.to_string()).collect();
    c.chunk_size = MIB as u64;
    c.chunk_concurrency = 3;
    c.space_reserve_bytes = 0;
    c.retries_per_endpoint = 1;
    c.retry_backoff = Duration::from_millis(20);
    c.save_interval = Duration::from_millis(30);
    c.progress_interval = Duration::from_millis(15);
    c.http.read_timeout = Duration::from_secs(5);
    c
}

fn request(repo: &str, file: &str, bytes: &[u8]) -> DownloadRequest {
    let mut r = DownloadRequest::new(repo, file);
    r.expected_sha256 = Some(sha256_hex(bytes));
    r.expected_size = Some(bytes.len() as u64);
    r
}

fn library(dir: &tempfile::TempDir) -> Library {
    Library::open(dir.path().join("lib")).unwrap()
}

fn part_files(lib: &Library) -> Vec<String> {
    std::fs::read_dir(lib.downloads_dir())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_file())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect()
}

async fn wait_for(mut cond: impl FnMut() -> bool, what: &str) {
    for _ in 0..600 {
        if cond() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for {what}");
}

#[tokio::test(flavor = "multi_thread")]
async fn downloads_verifies_stores_and_links() {
    let srv = TestServer::start().await;
    let bytes = data(5 * MIB + 123, 1);
    srv.put("o/r", "sub/model.bin", bytes.clone());
    let d = tempfile::tempdir().unwrap();
    let lib = library(&d);
    let sink = Arc::new(CollectSink::default());
    let dl = Downloader::new(lib.clone(), cfg(&[&srv.url]), sink.clone()).unwrap();

    let out = dl.download(request("o/r", "sub/model.bin", &bytes)).await.unwrap();

    assert_eq!(out.placement, DownloadPlacement::Stored);
    assert!(out.verified);
    assert_eq!(out.sha256, sha256_hex(&bytes));
    assert_eq!(out.size, bytes.len() as u64);
    assert_eq!(out.endpoint.as_deref(), Some(srv.url.as_str()));
    assert_eq!(std::fs::read(&out.blob).unwrap(), bytes);
    assert_eq!(out.materialized, lib.models_dir().join("o").join("r").join("main").join("sub").join("model.bin"));
    assert!(same_file::is_same_file(&out.blob, &out.materialized).unwrap());
    // blob + models link; the .part name is gone
    assert_eq!(plinth_runtime::link_count(&out.blob), Some(2));
    assert!(part_files(&lib).is_empty(), "{:?}", part_files(&lib));
    let cas = lib.open_cas().unwrap();
    assert!(cas.entry(&out.sha256).unwrap().manifests.contains("o/r@main"));
    assert!(cas.verify_blob(&out.sha256).is_ok());
    // Plinth hashed this file as it came in: the digest is on record for this version of the file at the path the library
    // gave it, and for no other path
    assert_eq!(plinth_runtime::digests::recorded(lib.root(), &out.materialized), Some(out.sha256.clone()));
    assert_eq!(plinth_runtime::digests::origin(lib.root(), &out.materialized), Some(plinth_runtime::digests::Origin::Download));
    assert_eq!(plinth_runtime::digests::recorded(lib.root(), &out.blob), None);

    let ev = sink.events();
    assert_eq!(ev.first().unwrap().state, TaskState::Queued);
    assert!(ev.iter().any(|e| e.state == TaskState::Downloading && e.endpoint.as_deref() == Some(srv.url.as_str())));
    let verifying = ev.iter().find(|e| e.state == TaskState::Verifying).unwrap();
    assert_eq!((verifying.bytes_done, verifying.bytes_total), (bytes.len() as u64, bytes.len() as u64));
    assert_eq!(ev.last().unwrap().state, TaskState::Done);
    assert_eq!(ev.last().unwrap().bytes_done, bytes.len() as u64);
}

#[tokio::test(flavor = "multi_thread")]
async fn chunk_concurrency_is_bounded_but_used() {
    let srv = TestServer::start().await;
    let bytes = data(8 * MIB, 2);
    srv.put("o/r", "f.bin", bytes.clone());
    srv.set_mode(|m| m.throttle = Some(Duration::from_millis(5)));
    let d = tempfile::tempdir().unwrap();
    let dl = Downloader::new(library(&d), cfg(&[&srv.url]), Arc::new(NullSink)).unwrap();
    dl.download(request("o/r", "f.bin", &bytes)).await.unwrap();
    let max = srv.state.max_conns.load(Ordering::SeqCst);
    assert!(max >= 2 && max <= 3, "max concurrent connections {max}");
}

#[tokio::test(flavor = "multi_thread")]
async fn at_most_two_files_download_at_once() {
    let srv = TestServer::start().await;
    let mut reqs = Vec::new();
    for i in 0..4 {
        let b = data(2 * MIB, 10 + i);
        srv.put("o/r", &format!("f{i}.bin"), b.clone());
        reqs.push(request("o/r", &format!("f{i}.bin"), &b));
    }
    srv.set_mode(|m| m.throttle = Some(Duration::from_millis(8)));
    let d = tempfile::tempdir().unwrap();
    let mut c = cfg(&[&srv.url]);
    c.chunk_concurrency = 1;
    let dl = Downloader::new(library(&d), c, Arc::new(NullSink)).unwrap();
    let handles: Vec<_> = reqs.into_iter().map(|r| dl.start(r).unwrap()).collect();
    for h in handles {
        h.wait().await.unwrap();
    }
    assert_eq!(srv.state.max_distinct_paths.load(Ordering::SeqCst), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn store_hit_skips_the_network_even_for_another_repo() {
    let srv = TestServer::start().await;
    let bytes = data(3 * MIB, 3);
    srv.put("o/r", "a.bin", bytes.clone());
    srv.put("o/other", "b.bin", bytes.clone());
    let d = tempfile::tempdir().unwrap();
    let lib = library(&d);
    let sink = Arc::new(CollectSink::default());
    let dl = Downloader::new(lib.clone(), cfg(&[&srv.url]), sink.clone()).unwrap();
    let first = dl.download(request("o/r", "a.bin", &bytes)).await.unwrap();
    let requests_after_first = srv.requests();

    let second = dl.download(request("o/other", "b.bin", &bytes)).await.unwrap();
    assert_eq!(second.placement, DownloadPlacement::AlreadyInStore);
    assert_eq!(srv.requests(), requests_after_first, "no request for a hash the store already has");
    assert_eq!(second.blob, first.blob);
    assert!(same_file::is_same_file(&second.materialized, &first.blob).unwrap());
    // a link to a blob that was already there was not hashed by this download: no digest is recorded for it
    assert_eq!(plinth_runtime::digests::recorded(lib.root(), &second.materialized), None);
    assert_eq!(plinth_runtime::link_count(&first.blob), Some(3));
    assert_eq!(sink.events().last().unwrap().state, TaskState::Skipped);
}

#[tokio::test(flavor = "multi_thread")]
async fn killed_download_resumes_from_the_part_file() {
    let srv = TestServer::start().await;
    let bytes = data(10 * MIB, 4);
    srv.put("o/r", "big.bin", bytes.clone());
    srv.set_mode(|m| m.throttle = Some(Duration::from_millis(10)));
    let d = tempfile::tempdir().unwrap();
    let lib = library(&d);
    let sink = Arc::new(CollectSink::default());
    let dl = Downloader::new(lib.clone(), cfg(&[&srv.url]), sink.clone()).unwrap();
    let h = dl.start(request("o/r", "big.bin", &bytes)).unwrap();
    wait_for(|| sink.events().iter().any(|e| e.bytes_done >= 4 * MIB as u64), "4 MiB downloaded").await;
    // Let at least one state save happen, then "crash".
    tokio::time::sleep(Duration::from_millis(120)).await;
    h.abort();
    let _ = h.wait().await;
    drop(dl);

    let names = part_files(&lib);
    assert!(names.iter().any(|n| n.ends_with(".part")) && names.iter().any(|n| n.ends_with(".part.json")), "{names:?}");
    let served_first_run = srv.served();
    assert!(served_first_run < bytes.len());

    // A brand-new downloader (new process, in effect) finishes the job.
    srv.set_mode(|m| m.throttle = None);
    let sink2 = Arc::new(CollectSink::default());
    let dl2 = Downloader::new(lib.clone(), cfg(&[&srv.url]), sink2.clone()).unwrap();
    let out = dl2.download(request("o/r", "big.bin", &bytes)).await.unwrap();
    assert!(out.resumed_bytes >= MIB as u64, "resumed {}", out.resumed_bytes);
    assert!(out.verified);
    assert_eq!(std::fs::read(&out.blob).unwrap(), bytes);
    // The second run fetched clearly less than the whole file.
    let second_run = srv.served() - served_first_run;
    assert!(second_run + out.resumed_bytes as usize <= bytes.len() + 3 * MIB, "second run fetched {second_run}");
    assert!(second_run < bytes.len() - MIB / 2, "second run fetched {second_run} of {}", bytes.len());
    assert!(part_files(&lib).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn endpoint_failure_falls_back_and_resumes_across_endpoints() {
    let a = TestServer::start().await;
    let b = TestServer::start().await;
    let bytes = data(8 * MIB, 5);
    a.put("o/r", "m.bin", bytes.clone());
    b.put("o/r", "m.bin", bytes.clone());
    // The first endpoint dies after about 3 MiB.
    a.set_mode(|m| m.budget = Some(3 * MIB));
    let d = tempfile::tempdir().unwrap();
    let lib = library(&d);
    let mut c = cfg(&[&a.url, &b.url]);
    c.chunk_concurrency = 1;
    let sink = Arc::new(CollectSink::default());
    let dl = Downloader::new(lib, c, sink.clone()).unwrap();
    let out = dl.download(request("o/r", "m.bin", &bytes)).await.unwrap();

    assert_eq!(out.endpoint.as_deref(), Some(b.url.as_str()));
    assert!(out.failed_endpoints.iter().any(|f| f.starts_with(&a.url)), "{:?}", out.failed_endpoints);
    assert_eq!(std::fs::read(&out.blob).unwrap(), bytes);
    // The second endpoint only served what the first had not delivered.
    assert!(b.served() < bytes.len() - 2 * MIB, "b served {} of {}", b.served(), bytes.len());
    assert!(b.range_starts().iter().all(|&s| s > 0), "b must not restart from 0: {:?}", b.range_starts());
    let ev = sink.events();
    assert!(ev.iter().any(|e| e.endpoint.as_deref() == Some(a.url.as_str())));
    assert!(ev.iter().any(|e| e.state == TaskState::Downloading && e.endpoint.as_deref() == Some(b.url.as_str())));
}

#[tokio::test]
async fn recovery_keeps_a_truncated_prefix_when_a_mirror_ignores_range() {
    let a = TestServer::start().await;
    let b = TestServer::start().await;
    let bytes = data(8192, 41);
    let cut = 1234;
    a.put("o/r", "m.bin", bytes.clone());
    b.put("o/r", "m.bin", bytes.clone());
    a.set_mode(|m| m.budget = Some(cut));
    b.set_mode(|m| m.ignore_range = true);
    let d = tempfile::tempdir().unwrap();
    let lib = library(&d);
    let dl = Downloader::new(lib.clone(), cfg(&[&a.url, &b.url]), Arc::new(NullSink)).unwrap();
    let req = request("o/r", "m.bin", &bytes);
    assert!(matches!(dl.download(req.clone()).await, Err(Error::AllEndpointsFailed { .. })));
    assert_eq!(b.range_starts(), [cut as u64]);
    assert!(lib.open_cas().unwrap().index().blobs.is_empty());

    a.set_mode(|m| m.budget = None);
    let out = dl.download(req).await.unwrap();
    assert_eq!(out.resumed_bytes, cut as u64);
    assert_eq!(a.served(), bytes.len());
    assert!(out.verified);
    assert_eq!(std::fs::read(out.blob).unwrap(), bytes);
}

#[tokio::test]
async fn recovery_rejects_a_larger_200() {
    let srv = TestServer::start().await;
    let d = tempfile::tempdir().unwrap();
    let lib = library(&d);
    let dl = Downloader::new(lib.clone(), cfg(&[&srv.url]), Arc::new(NullSink)).unwrap();
    let mut req = DownloadRequest::new("o/r", "m.bin");
    req.expected_size = Some(4);
    srv.put("o/r", "m.bin", b"abcdef".to_vec());
    for omit_length in [false, true] {
        srv.set_mode(|m| {
            m.ignore_range = true;
            m.omit_length = omit_length;
        });
        assert!(matches!(dl.download(req.clone()).await, Err(Error::AllEndpointsFailed { .. })));
        assert!(lib.open_cas().unwrap().index().blobs.is_empty());
    }
}

#[tokio::test]
async fn recovery_continues_from_a_server_capped_range_at_a_pinned_commit() {
    let srv = TestServer::start().await;
    let d = tempfile::tempdir().unwrap();
    let dl = Downloader::new(library(&d), cfg(&[&srv.url]), Arc::new(NullSink)).unwrap();
    let mut req = DownloadRequest::new("o/r", "m.bin");
    req.revision = "a".repeat(40);
    req.expected_size = Some(8);
    let path = format!("/o/r/resolve/{}/m.bin", req.revision);
    srv.state.files.lock().unwrap().insert(path, b"abcdefgh".to_vec());
    srv.set_mode(|m| m.range_limit = Some(3));
    let out = dl.download(req).await.unwrap();
    assert_eq!(srv.range_starts(), [0, 3, 6]);
    assert_eq!(std::fs::read(out.blob).unwrap(), b"abcdefgh");
}

#[tokio::test]
async fn recovery_rejects_a_contradictory_206() {
    let srv = TestServer::start().await;
    let d = tempfile::tempdir().unwrap();
    let lib = library(&d);
    let dl = Downloader::new(lib.clone(), cfg(&[&srv.url]), Arc::new(NullSink)).unwrap();
    let mut req = DownloadRequest::new("o/r", "m.bin");
    req.expected_size = Some(4);
    srv.put("o/r", "m.bin", b"abcd".to_vec());
    srv.set_mode(|m| m.range_end = Some(1));
    assert!(matches!(dl.download(req).await, Err(Error::AllEndpointsFailed { .. })));
    assert!(lib.open_cas().unwrap().index().blobs.is_empty());
}

#[tokio::test]
async fn recovery_restarts_an_unpinned_transfer_on_a_different_mirror() {
    let a = TestServer::start().await;
    let b = TestServer::start().await;
    let bytes = data(2 * MIB + 5, 42);
    a.put("o/r", "m.bin", data(bytes.len(), 43));
    a.set_mode(|m| m.budget = Some(MIB + 7));
    b.put("o/r", "m.bin", bytes.clone());
    let d = tempfile::tempdir().unwrap();
    let mut config = cfg(&[&a.url, &b.url]);
    config.chunk_concurrency = 1;
    let dl = Downloader::new(library(&d), config, Arc::new(NullSink)).unwrap();
    let mut req = DownloadRequest::new("o/r", "m.bin");
    req.expected_size = Some(bytes.len() as u64);
    let out = dl.download(req).await.unwrap();
    assert_eq!(a.range_starts(), [0, 0]);
    assert_eq!(b.range_starts(), [0]);
    assert_eq!(out.sha256, sha256_hex(&bytes));
    assert_eq!(std::fs::read(out.blob).unwrap(), bytes);
}

#[tokio::test]
async fn recovery_hash_failure_leaves_the_verified_file_intact() {
    plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
    let srv = TestServer::start().await;
    let d = tempfile::tempdir().unwrap();
    let lib = library(&d);
    let dl = Downloader::new(lib.clone(), cfg(&[&srv.url]), Arc::new(NullSink)).unwrap();
    srv.put("o/r", "m.bin", b"good".to_vec());
    let old = dl.download(request("o/r", "m.bin", b"good")).await.unwrap();
    srv.put("o/r", "m.bin", b"oops".to_vec());
    let req = request("o/r", "m.bin", b"next");
    assert!(matches!(dl.download(req.clone()).await, Err(Error::HashMismatch { .. })));
    assert_eq!(std::fs::read(&old.materialized).unwrap(), b"good");
    assert_eq!(std::fs::read(&old.blob).unwrap(), b"good");
    assert_eq!(lib.open_cas().unwrap().index().blobs.len(), 1);
    srv.put("o/r", "m.bin", b"next".to_vec());
    let new = dl.download(req).await.unwrap();
    assert_eq!(std::fs::read(new.materialized).unwrap(), b"next");
    assert_eq!(std::fs::read(old.blob).unwrap(), b"good");
}

#[tokio::test]
async fn recovery_never_splices_two_versions_of_an_unpinned_file() {
    let srv = TestServer::start().await;
    let d = tempfile::tempdir().unwrap();
    let dl = Downloader::new(library(&d), cfg(&[&srv.url]), Arc::new(NullSink)).unwrap();
    let mut req = DownloadRequest::new("o/r", "m.bin");
    req.expected_size = Some(8);
    srv.put("o/r", "m.bin", b"abcdefgh".to_vec());
    srv.set_mode(|m| m.budget = Some(3));
    assert!(matches!(dl.download(req.clone()).await, Err(Error::AllEndpointsFailed { .. })));
    srv.put("o/r", "m.bin", b"12345678".to_vec());
    srv.set_mode(|m| m.budget = None);
    let out = dl.download(req).await.unwrap();
    assert_eq!(std::fs::read(out.blob).unwrap(), b"12345678");
}

#[tokio::test(flavor = "multi_thread")]
async fn first_endpoint_unreachable_uses_the_second() {
    let b = TestServer::start().await;
    let bytes = data(2 * MIB, 6);
    b.put("o/r", "m.bin", bytes.clone());
    let d = tempfile::tempdir().unwrap();
    // Port 9 (discard) is closed on loopback, so the connection is refused at once.
    let dl = Downloader::new(library(&d), cfg(&["http://127.0.0.1:9", &b.url]), Arc::new(NullSink)).unwrap();
    let out = dl.download(request("o/r", "m.bin", &bytes)).await.unwrap();
    assert_eq!(out.endpoint.as_deref(), Some(b.url.as_str()));
    assert_eq!(out.failed_endpoints.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn all_endpoints_down_fails_and_keeps_nothing_in_the_store() {
    let a = TestServer::start().await;
    let b = TestServer::start().await;
    a.set_mode(|m| m.status = Some(503));
    b.set_mode(|m| m.status = Some(503));
    let bytes = data(2 * MIB, 7);
    let d = tempfile::tempdir().unwrap();
    let lib = library(&d);
    let dl = Downloader::new(lib.clone(), cfg(&[&a.url, &b.url]), Arc::new(NullSink)).unwrap();
    let err = dl.download(request("o/r", "m.bin", &bytes)).await.unwrap_err();
    match err {
        Error::AllEndpointsFailed { attempts } => assert_eq!(attempts.len(), 2, "{attempts:?}"),
        other => panic!("unexpected {other:?}"),
    }
    assert!(lib.open_cas().unwrap().index().blobs.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_hash_is_quarantined_never_stored() {
    let srv = TestServer::start().await;
    let bytes = data(2 * MIB + 5, 8);
    srv.put("o/r", "m.bin", bytes.clone());
    let d = tempfile::tempdir().unwrap();
    let lib = library(&d);
    let dl = Downloader::new(lib.clone(), cfg(&[&srv.url]), Arc::new(NullSink)).unwrap();
    let mut req = request("o/r", "m.bin", &bytes);
    req.expected_sha256 = Some("ab".repeat(32));
    let err = dl.download(req).await.unwrap_err();
    let Error::HashMismatch { expected, actual, quarantined, origin } = err else { panic!("{err:?}") };
    assert_eq!(expected, "ab".repeat(32));
    assert_eq!(actual, sha256_hex(&bytes));
    assert_eq!(origin.as_deref(), Some(format!("Hugging Face ({})", srv.url).as_str()), "the mismatch names the source that served the bytes");
    assert!(quarantined.starts_with(lib.quarantine_dir()));
    assert_eq!(std::fs::read(&quarantined).unwrap(), bytes);
    assert!(quarantined.with_extension("bad.json").exists());
    assert!(lib.open_cas().unwrap().index().blobs.is_empty());
    assert!(std::fs::read_dir(lib.store_dir().join("sha256")).unwrap().next().is_none());
    assert!(part_files(&lib).is_empty());
    assert!(!lib.models_dir().join("o").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn not_enough_free_space_is_refused_before_any_request() {
    let srv = TestServer::start().await;
    let bytes = data(MIB, 9);
    srv.put("o/r", "m.bin", bytes.clone());
    let d = tempfile::tempdir().unwrap();
    let lib = library(&d);
    let mut c = cfg(&[&srv.url]);
    c.space_reserve_bytes = u64::MAX / 2; // more than any disk has
    let dl = Downloader::new(lib.clone(), c, Arc::new(NullSink)).unwrap();
    let err = dl.download(request("o/r", "m.bin", &bytes)).await.unwrap_err();
    assert!(matches!(err, Error::InsufficientSpace { .. }), "{err:?}");
    assert_eq!(srv.requests(), 0);
    assert!(part_files(&lib).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn pause_stops_transfer_resume_finishes() {
    let srv = TestServer::start().await;
    let bytes = data(8 * MIB, 11);
    srv.put("o/r", "m.bin", bytes.clone());
    srv.set_mode(|m| m.throttle = Some(Duration::from_millis(10)));
    let d = tempfile::tempdir().unwrap();
    let lib = library(&d);
    let sink = Arc::new(CollectSink::default());
    let dl = Downloader::new(lib.clone(), cfg(&[&srv.url]), sink.clone()).unwrap();
    let h = dl.start(request("o/r", "m.bin", &bytes)).unwrap();
    wait_for(|| sink.events().iter().any(|e| e.bytes_done >= 2 * MIB as u64), "2 MiB").await;

    h.pause();
    wait_for(|| sink.events().iter().any(|e| e.state == TaskState::Paused), "paused event").await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let at_pause = srv.served();
    tokio::time::sleep(Duration::from_millis(300)).await;
    // At most the writes that were already in flight.
    assert!(srv.served() - at_pause <= 2 * MIB, "still transferring while paused");
    assert!(!h.is_finished());
    assert!(part_files(&lib).iter().any(|n| n.ends_with(".part.json")));

    h.resume();
    let out = h.wait().await.unwrap();
    assert_eq!(std::fs::read(&out.blob).unwrap(), bytes);
    assert!(out.verified);
}

#[tokio::test(flavor = "multi_thread")]
async fn paused_download_gives_its_slot_to_a_queued_one() {
    let srv = TestServer::start().await;
    let big = data(8 * MIB, 21);
    srv.put("o/r", "big.bin", big.clone());
    let mut small = Vec::new();
    for i in 0..2 {
        let b = data(MIB, 30 + i);
        srv.put("o/r", &format!("s{i}.bin"), b.clone());
        small.push((format!("s{i}.bin"), b));
    }
    srv.set_mode(|m| m.throttle = Some(Duration::from_millis(10)));
    let d = tempfile::tempdir().unwrap();
    let sink = Arc::new(CollectSink::default());
    let mut c = cfg(&[&srv.url]);
    c.max_parallel_files = 1;
    let dl = Downloader::new(library(&d), c, sink.clone()).unwrap();
    let h_big = dl.start(request("o/r", "big.bin", &big)).unwrap();
    wait_for(|| sink.events().iter().any(|e| e.bytes_done > 0), "first bytes").await;
    let h_small = dl.start(request("o/r", &small[0].0, &small[0].1)).unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!h_small.is_finished(), "the single slot is taken");

    h_big.pause();
    srv.set_mode(|m| m.throttle = None);
    let r = tokio::time::timeout(Duration::from_secs(10), h_small.wait()).await.expect("small file gets the freed slot");
    r.unwrap();
    h_big.resume();
    h_big.wait().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn manager_cancel_saves_ranges_for_a_new_attempt_with_the_same_digest() {
    let srv = TestServer::start().await;
    let bytes = data(8 * MIB, 12);
    srv.put("o/r", "model.gguf", bytes.clone());
    srv.set_mode(|m| m.throttle = Some(Duration::from_millis(10)));
    let d = tempfile::tempdir().unwrap();
    let lib = library(&d);
    let sink = Arc::new(CollectSink::default());
    let dl = Downloader::new(lib.clone(), cfg(&[&srv.url]), sink.clone()).unwrap();
    let h = dl.start(request("o/r", "model.gguf", &bytes)).unwrap();
    wait_for(|| sink.events().iter().any(|e| e.bytes_done >= MIB as u64), "1 MiB").await;
    h.pause();
    wait_for(|| sink.events().iter().any(|e| e.state == TaskState::Paused), "paused").await;
    h.cancel_keep_partial();
    assert!(matches!(h.wait().await, Err(Error::Cancelled)));
    assert!(lib.open_cas().unwrap().index().blobs.is_empty());
    drop(dl);
    srv.set_mode(|m| m.throttle = None);
    let fresh = Downloader::new(lib, cfg(&[&srv.url]), Arc::new(NullSink)).unwrap();
    let result = fresh.download(request("o/r", "model.gguf", &bytes)).await.unwrap();
    assert!(result.resumed_bytes >= MIB as u64);
    assert_eq!(std::fs::read(result.materialized).unwrap(), bytes);
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_deletes_the_partial_files() {
    let srv = TestServer::start().await;
    let bytes = data(8 * MIB, 12);
    srv.put("o/r", "m.bin", bytes.clone());
    srv.set_mode(|m| m.throttle = Some(Duration::from_millis(10)));
    let d = tempfile::tempdir().unwrap();
    let lib = library(&d);
    let sink = Arc::new(CollectSink::default());
    let dl = Downloader::new(lib.clone(), cfg(&[&srv.url]), sink.clone()).unwrap();
    let h = dl.start(request("o/r", "m.bin", &bytes)).unwrap();
    wait_for(|| sink.events().iter().any(|e| e.bytes_done >= MIB as u64), "1 MiB").await;
    h.cancel();
    let err = h.wait().await.unwrap_err();
    assert!(matches!(err, Error::Cancelled));
    assert!(part_files(&lib).is_empty(), "{:?}", part_files(&lib));
    assert!(lib.open_cas().unwrap().index().blobs.is_empty());
    assert_eq!(sink.events().last().unwrap().state, TaskState::Cancelled);
    // The same file can be downloaded again afterwards.
    srv.set_mode(|m| m.throttle = None);
    dl.download(request("o/r", "m.bin", &bytes)).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_ignores_range_is_rejected_for_multi_chunk_files_but_fine_for_one_chunk() {
    let srv = TestServer::start().await;
    let big = data(3 * MIB, 13);
    let small = data(MIB / 2, 14);
    srv.put("o/r", "big.bin", big.clone());
    srv.put("o/r", "small.bin", small.clone());
    srv.set_mode(|m| m.ignore_range = true);
    let d = tempfile::tempdir().unwrap();
    let dl = Downloader::new(library(&d), cfg(&[&srv.url]), Arc::new(NullSink)).unwrap();
    // chunk 0 starts at byte 0 and is served with a 200 whose body is cut at the chunk end; chunk 1 cannot work
    let err = dl.download(request("o/r", "big.bin", &big)).await.unwrap_err();
    assert!(matches!(err, Error::AllEndpointsFailed { .. }), "{err:?}");
    let ok = dl.download(request("o/r", "small.bin", &small)).await.unwrap();
    assert_eq!(std::fs::read(&ok.blob).unwrap(), small);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_asset_on_a_server_without_ranges_arrives_as_one_request() {
    let srv = TestServer::start().await;
    let bytes = data(3 * MIB + 5, 31);
    srv.put("o/r", "tool.bin", bytes.clone());
    srv.set_mode(|m| m.ignore_range = true);
    let d = tempfile::tempdir().unwrap();
    let lib = library(&d);
    let dest = lib.root().join("components").join("tool.bin");
    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
    let dl = Downloader::new(lib.clone(), cfg(&[&srv.url]), Arc::new(NullSink)).unwrap();
    let urls = vec![format!("{}/o/r/resolve/main/tool.bin", srv.url)];
    // the same file as a model download would be refused (several chunks), the asset path copes
    dl.download_asset(&asset(&urls, &bytes, dest.clone())).await.unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), bytes);
    assert!(part_files(&lib).is_empty(), "{:?}", part_files(&lib));
}

#[tokio::test(flavor = "multi_thread")]
async fn unpinned_moving_revision_still_refreshes_the_cached_model_entry() {
    let srv = TestServer::start().await;
    let old = data(48 * 1024 + 7, 41);
    let new = data(64 * 1024 + 3, 42);
    srv.put("o/r", "m.bin", old.clone());
    let d = tempfile::tempdir().unwrap();
    let dl = Downloader::new(library(&d), cfg(&[&srv.url]), Arc::new(NullSink)).unwrap();
    let first = dl.download(DownloadRequest::new("o/r", "m.bin")).await.unwrap();
    assert!(!first.verified);
    assert_eq!(std::fs::read(&first.materialized).unwrap(), old);

    srv.put("o/r", "m.bin", new.clone());
    let second = dl.download(DownloadRequest::new("o/r", "m.bin")).await.unwrap();
    assert!(!second.verified);
    assert_eq!(std::fs::read(&second.materialized).unwrap(), new, "an unpinned download refreshes the existing cached model entry");
    assert_eq!(std::fs::read(lib_models_path(&d)).unwrap(), new);
    assert!(part_files(&library(&d)).is_empty());
}

fn lib_models_path(d: &tempfile::TempDir) -> std::path::PathBuf {
    library(d).models_dir().join("o").join("r").join("main").join("m.bin")
}

#[tokio::test(flavor = "multi_thread")]
async fn size_and_hash_unknown_are_probed_and_computed() {
    let srv = TestServer::start().await;
    let bytes = data(3 * MIB + 7, 15);
    srv.put("o/r", "m.bin", bytes.clone());
    let d = tempfile::tempdir().unwrap();
    let dl = Downloader::new(library(&d), cfg(&[&srv.url]), Arc::new(NullSink)).unwrap();
    let out = dl.download(DownloadRequest::new("o/r", "m.bin")).await.unwrap();
    assert!(!out.verified);
    assert_eq!(out.sha256, sha256_hex(&bytes));
    assert_eq!(out.size, bytes.len() as u64);
}

#[tokio::test(flavor = "multi_thread")]
async fn lookup_reads_size_and_lfs_oid() {
    let srv = TestServer::start().await;
    let bytes = data(100_000, 16);
    srv.put("o/r", "sub/m.gguf", bytes.clone());
    let http = plinth_runtime::download::remote::HttpConfig::default();
    let r = lookup_file(&http, &["http://127.0.0.1:9".to_string(), srv.url.clone()], "o/r", "main", "sub/m.gguf").await.unwrap();
    assert_eq!(r.size, 100_000);
    assert_eq!(r.sha256.as_deref(), Some(sha256_hex(&bytes).as_str()));
    assert_eq!(r.endpoint, srv.url);
    assert!(lookup_file(&http, &[srv.url.clone()], "o/r", "main", "nope.bin").await.is_err());
}

/// Issue #76: a mirror may 308 a resolve/paths-info request to the official host. A failed lookup
/// must name the final URL it ended at, in the recorded attempt.
#[tokio::test(flavor = "multi_thread")]
async fn lookup_failure_names_the_final_url_after_a_redirect() {
    let srv = TestServer::start().await;
    // the mirror 308s the resolve path to a dead end on this same server (404 there)
    srv.redirect("/o/r/resolve/main/m.gguf", &format!("{}/o/r/resolve/main/other.bin", srv.url));
    let http = plinth_runtime::download::remote::HttpConfig::default();
    let e = lookup_file(&http, &[srv.url.clone()], "o/r", "main", "m.gguf").await.unwrap_err();
    let text = format!("{e}");
    assert!(text.contains("other.bin"), "the attempt names where the redirect ended: {text}");
    assert!(matches!(e, Error::AllEndpointsFailed { .. }), "{e:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_same_file_cannot_be_started_twice() {
    let srv = TestServer::start().await;
    let bytes = data(4 * MIB, 17);
    srv.put("o/r", "m.bin", bytes.clone());
    srv.set_mode(|m| m.throttle = Some(Duration::from_millis(10)));
    let d = tempfile::tempdir().unwrap();
    let dl = Downloader::new(library(&d), cfg(&[&srv.url]), Arc::new(NullSink)).unwrap();
    let h = dl.start(request("o/r", "m.bin", &bytes)).unwrap();
    assert!(matches!(dl.start(request("o/r", "m.bin", &bytes)), Err(Error::InvalidRequest(_))));
    h.cancel();
    let _ = h.wait().await;
    // free again once the first one is gone
    srv.set_mode(|m| m.throttle = None);
    dl.download(request("o/r", "m.bin", &bytes)).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn unsafe_requests_are_rejected() {
    let d = tempfile::tempdir().unwrap();
    let dl = Downloader::new(library(&d), cfg(&["http://127.0.0.1:9"]), Arc::new(NullSink)).unwrap();
    for file in ["../x", "/abs", "a//b", "C:evil", "a\\b", ""] {
        assert!(dl.start(DownloadRequest::new("o/r", file)).is_err(), "{file:?}");
    }
    let mut r = DownloadRequest::new("o/r", "f");
    r.expected_sha256 = Some("xyz".into());
    assert!(dl.start(r).is_err());
}

fn asset(srv_urls: &[String], bytes: &[u8], dest: std::path::PathBuf) -> plinth_runtime::AssetRequest {
    plinth_runtime::AssetRequest {
        name: "tool.bin".into(),
        urls: srv_urls.to_vec(),
        sha256: sha256_hex(bytes),
        size: bytes.len() as u64,
        dest,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn asset_goes_to_dest_and_falls_back_to_the_next_url() {
    let srv = TestServer::start().await;
    let bytes = data(3 * MIB + 7, 21);
    srv.put("o/r", "tool.bin", bytes.clone());
    let d = tempfile::tempdir().unwrap();
    let lib = library(&d);
    let dest = lib.root().join("components").join("tool.bin");
    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
    let dl = Downloader::new(lib.clone(), cfg(&["http://127.0.0.1:9"]), Arc::new(NullSink)).unwrap();
    // the first URL is dead (a mirror), the second one serves the file
    let urls = vec!["http://127.0.0.1:9/o/r/resolve/main/tool.bin".to_string(), format!("{}/o/r/resolve/main/tool.bin", srv.url)];
    let out = dl.download_asset(&asset(&urls, &bytes, dest.clone())).await.unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), bytes);
    assert!(out.verified);
    assert_eq!(out.size, bytes.len() as u64);
    assert!(!out.failed_endpoints.is_empty(), "the dead mirror must be reported");
    assert!(part_files(&lib).is_empty(), "{:?}", part_files(&lib));
    // the model store is untouched
    assert!(std::fs::read_dir(lib.models_dir()).map(|mut r| r.next().is_none()).unwrap_or(true));

    // a second call finds the verified file at dest and makes no request
    let before = srv.requests();
    let again = dl.download_asset(&asset(&urls, &bytes, dest.clone())).await.unwrap();
    assert_eq!(again.placement, DownloadPlacement::AlreadyInStore);
    assert_eq!(srv.requests(), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn asset_with_the_wrong_hash_is_quarantined_and_dest_stays_empty() {
    let srv = TestServer::start().await;
    let bytes = data(MIB, 22);
    srv.put("o/r", "tool.bin", bytes.clone());
    let d = tempfile::tempdir().unwrap();
    let lib = library(&d);
    let dest = lib.root().join("tool.bin");
    let dl = Downloader::new(lib.clone(), cfg(&[&srv.url]), Arc::new(NullSink)).unwrap();
    let mut a = asset(&[format!("{}/o/r/resolve/main/tool.bin", srv.url)], &bytes, dest.clone());
    a.sha256 = sha256_hex(b"something else");
    let err = dl.download_asset(&a).await.unwrap_err();
    assert!(matches!(err, Error::HashMismatch { .. }), "{err:?}");
    assert!(!dest.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn asset_without_a_pin_or_https_is_refused() {
    let d = tempfile::tempdir().unwrap();
    let lib = library(&d);
    let dl = Downloader::new(lib.clone(), cfg(&["http://127.0.0.1:9"]), Arc::new(NullSink)).unwrap();
    let bytes = b"x".to_vec();
    let ok = asset(&["https://example.invalid/a".to_string()], &bytes, lib.root().join("a"));
    let mut no_size = ok.clone();
    no_size.size = 0;
    let mut bad_hash = ok.clone();
    bad_hash.sha256 = "abc".into();
    let mut plain_http = ok.clone();
    plain_http.urls = vec!["http://example.invalid/a".into()];
    let mut no_url = ok.clone();
    no_url.urls.clear();
    for a in [no_size, bad_hash, plain_http, no_url] {
        assert!(dl.start_asset(&a).is_err(), "{a:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn head_url_reports_size_and_falls_back_to_a_range_probe() {
    let srv = TestServer::start().await;
    srv.put("o/r", "h.bin", data(12_345, 23));
    let http = plinth_runtime::download::remote::HttpConfig::default();
    let ok = plinth_runtime::download::remote::head_url(&http, &format!("{}/o/r/resolve/main/h.bin", srv.url)).await.unwrap();
    assert_eq!(ok.size, Some(12_345));
    let missing = plinth_runtime::download::remote::head_url(&http, &format!("{}/o/r/resolve/main/none.bin", srv.url)).await.unwrap();
    assert_eq!(missing.size, None);
    assert!(missing.error.is_some());
    let dead = plinth_runtime::download::remote::head_url(&http, "http://127.0.0.1:9/x").await.unwrap();
    assert_eq!(dead.size, None);
    assert!(dead.error.is_some());
}

// ---- disk budget (PLINTH_MAX_NEW_BYTES) -------------------------------------------------------

mod budget {
    use super::*;
    use plinth_runtime::budget::{Budget, FILE_NAME};

    fn used(lib: &Library) -> u64 {
        Budget::new(lib.root(), u64::MAX).used().unwrap()
    }

    /// The path as the ledger records it: library-relative, `/` between parts, lower case.
    fn key(lib: &Library, path: &std::path::Path) -> String {
        path.strip_prefix(lib.root()).unwrap().to_string_lossy().replace('\\', "/").to_lowercase()
    }

    /// Adds `bytes` to the ledger with no path record, as a step of the same library that records no path (or an older build) leaves
    /// them: counted, but nothing can claim them later.
    fn add_unattributed(lib: &Library, bytes: u64) {
        use std::io::{Read, Seek, SeekFrom, Write};
        let mut f = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(lib.root().join(FILE_NAME)).unwrap();
        f.lock().unwrap();
        let mut s = String::new();
        f.read_to_string(&mut s).unwrap();
        let mut v: serde_json::Value = serde_json::from_str(&s).unwrap_or(serde_json::json!({ "version": 1, "log": [] }));
        let now = v["used_bytes"].as_u64().unwrap_or(0);
        v["used_bytes"] = serde_json::json!(now + bytes);
        f.seek(SeekFrom::Start(0)).unwrap();
        f.set_len(0).unwrap();
        f.write_all(v.to_string().as_bytes()).unwrap();
        f.flush().unwrap();
        f.unlock().unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_download_that_does_not_fit_is_refused_before_any_request() {
        let srv = TestServer::start().await;
        let bytes = data(5 * MIB, 41);
        srv.put("o/r", "big.bin", bytes.clone());
        let d = tempfile::tempdir().unwrap();
        let lib = library(&d);
        let budget = Budget::new(lib.root(), 4 * MIB as u64);
        let dl = Downloader::with_budget(lib.clone(), cfg(&[&srv.url]), Arc::new(NullSink), Some(budget)).unwrap();

        let e = dl.download(request("o/r", "big.bin", &bytes)).await.unwrap_err();

        let msg = e.to_string();
        assert!(msg.contains("Disk budget") && msg.contains("Nothing was written"), "{msg}");
        assert_eq!(srv.served(), 0, "no bytes may be fetched");
        assert!(part_files(&lib).is_empty(), "{:?}", part_files(&lib));
        assert_eq!(used(&lib), 0);
        assert!(lib.open_cas().unwrap().stored_size(&sha256_hex(&bytes)).is_none());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_total_is_kept_in_the_library_and_shared_by_the_next_download() {
        let srv = TestServer::start().await;
        let a = data(3 * MIB, 42);
        let b = data(3 * MIB, 43);
        srv.put("o/r", "a.bin", a.clone());
        srv.put("o/r", "b.bin", b.clone());
        let d = tempfile::tempdir().unwrap();
        let lib = library(&d);
        let limit = 5 * MIB as u64;
        let dl = Downloader::with_budget(lib.clone(), cfg(&[&srv.url]), Arc::new(NullSink), Some(Budget::new(lib.root(), limit))).unwrap();

        dl.download(request("o/r", "a.bin", &a)).await.unwrap();
        assert_eq!(used(&lib), a.len() as u64);
        assert!(lib.root().join(FILE_NAME).is_file());

        // a new downloader (a new run) reads the same ledger
        let dl2 = Downloader::with_budget(lib.clone(), cfg(&[&srv.url]), Arc::new(NullSink), Some(Budget::new(lib.root(), limit))).unwrap();
        let before = srv.served();
        let e = dl2.download(request("o/r", "b.bin", &b)).await.unwrap_err();
        assert!(e.to_string().contains("Disk budget"), "{e}");
        assert_eq!(srv.served(), before);
        assert_eq!(used(&lib), a.len() as u64);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_file_already_in_the_store_costs_nothing() {
        let srv = TestServer::start().await;
        let a = data(3 * MIB, 44);
        srv.put("o/r", "a.bin", a.clone());
        let d = tempfile::tempdir().unwrap();
        let lib = library(&d);
        let dl = Downloader::with_budget(lib.clone(), cfg(&[&srv.url]), Arc::new(NullSink), Some(Budget::new(lib.root(), 4 * MIB as u64))).unwrap();
        dl.download(request("o/r", "a.bin", &a)).await.unwrap();
        srv.put("o/r2", "same.bin", a.clone());
        let out = dl.download(request("o/r2", "same.bin", &a)).await.unwrap();
        assert_eq!(out.placement, DownloadPlacement::AlreadyInStore);
        assert_eq!(used(&lib), a.len() as u64);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn writing_past_the_budget_aborts_and_deletes_the_partial_file() {
        let srv = TestServer::start().await;
        let bytes = data(8 * MIB, 45);
        srv.put("o/r", "grow.bin", bytes.clone());
        srv.set_mode(|m| m.throttle = Some(Duration::from_millis(15)));
        let d = tempfile::tempdir().unwrap();
        let lib = library(&d);
        let limit = 10 * MIB as u64;
        let sink = Arc::new(CollectSink::default());
        let dl = Downloader::with_budget(lib.clone(), cfg(&[&srv.url]), sink.clone(), Some(Budget::new(lib.root(), limit))).unwrap();
        let h = dl.start(request("o/r", "grow.bin", &bytes)).unwrap();

        // The estimate was fine when the download started; then another process uses 5 MiB of
        // the same library budget (it writes the shared ledger under its lock).
        wait_for(|| sink.events().iter().any(|e| e.bytes_done > 0), "the first bytes").await;
        add_unattributed(&lib, 5 * MIB as u64);

        let e = h.wait().await.unwrap_err();
        let msg = e.to_string();
        assert!(msg.contains("exceeded while writing") && msg.contains("removed"), "{msg}");
        assert!(part_files(&lib).is_empty(), "partial file left: {:?}", part_files(&lib));
        assert!(lib.open_cas().unwrap().stored_size(&sha256_hex(&bytes)).is_none());
        assert_eq!(used(&lib), 5 * MIB as u64, "only the other process's bytes remain counted");
        assert_eq!(sink.events().last().unwrap().state, TaskState::Failed);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_wrong_value_in_the_environment_is_an_error_and_unset_means_no_limit() {
        // Only the pure parser is exercised, so the process environment is left alone.
        let d = tempfile::tempdir().unwrap();
        assert!(Budget::from_value(d.path(), Some("5GB")).is_err());
        assert!(Budget::from_value(d.path(), None).unwrap().is_none());
        let e: Error = Budget::from_value(d.path(), Some("x")).unwrap_err().into();
        assert!(e.to_string().contains("PLINTH_MAX_NEW_BYTES"), "{e}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn without_a_budget_nothing_is_tracked() {
        let srv = TestServer::start().await;
        let a = data(2 * MIB, 46);
        srv.put("o/r", "a.bin", a.clone());
        let d = tempfile::tempdir().unwrap();
        let lib = library(&d);
        let dl = Downloader::with_budget(lib.clone(), cfg(&[&srv.url]), Arc::new(NullSink), None).unwrap();
        dl.download(request("o/r", "a.bin", &a)).await.unwrap();
        assert!(!lib.root().join(FILE_NAME).exists());
    }

    /// A part written before the ledger existed is room that was never charged: finishing the download counts and records only the
    /// bytes this run wrote, deleting the blob gives back those and nothing else, and the bytes of the old part are never refunded
    /// because they never had a record. An unrelated charge of another step is not pulled into the blob either.
    #[tokio::test(flavor = "multi_thread")]
    async fn finishing_a_part_from_before_the_ledger_refunds_only_what_this_run_wrote() {
        let srv = TestServer::start().await;
        let bytes = data(8 * MIB, 47);
        srv.put("o/r", "resumed.bin", bytes.clone());
        srv.set_mode(|m| m.throttle = Some(Duration::from_millis(8)));
        let d = tempfile::tempdir().unwrap();
        let lib = library(&d);
        // the first part is written by a downloader without a budget: no ledger, no record for it. The budget is passed as
        // `None` rather than read from the environment, so a PLINTH_MAX_NEW_BYTES a parent set cannot put a ledger here.
        let sink = Arc::new(CollectSink::default());
        let dl = Downloader::with_budget(lib.clone(), cfg(&[&srv.url]), sink.clone(), None).unwrap();
        let h = dl.start(request("o/r", "resumed.bin", &bytes)).unwrap();
        wait_for(|| sink.events().iter().any(|e| e.bytes_done >= 2 * MIB as u64), "2 MiB downloaded").await;
        // let at least one resume state save happen before the app is gone
        tokio::time::sleep(Duration::from_millis(120)).await;
        h.abort();
        let _ = h.wait().await;
        drop(dl);
        assert!(!lib.root().join(FILE_NAME).exists(), "the first download had no budget");
        assert!(part_files(&lib).iter().any(|n| n.ends_with(".part")));
        // another step of this library left a charge with no path record
        let unattributed = 3 * MIB as u64;
        add_unattributed(&lib, unattributed);

        srv.set_mode(|m| m.throttle = None);
        let budget = Budget::new(lib.root(), 64 * MIB as u64);
        let dl2 = Downloader::with_budget(lib.clone(), cfg(&[&srv.url]), Arc::new(NullSink), Some(budget.clone())).unwrap();
        let out = dl2.download(request("o/r", "resumed.bin", &bytes)).await.unwrap();
        assert!(out.resumed_bytes >= MIB as u64, "resumed {}", out.resumed_bytes);
        let used_now = used(&lib);
        assert!(used_now > unattributed);
        let written_here = used_now - unattributed;
        assert!(written_here < bytes.len() as u64, "the part from before the ledger is not charged");
        assert_eq!(budget.charged_paths().unwrap(), vec![(key(&lib, &out.blob), written_here)], "the record is this run's bytes only");
        assert_eq!(budget.dead_records().unwrap().count, 0);
        // deleting the blob gives back what was charged for it, and not the whole file (with a record of the full size it would
        // have refunded part of the unrelated charge as well)
        let blob = out.blob.clone();
        let deleted = plinth_runtime::budget::Deleted { path: blob, freed: bytes.len() as u64 };
        assert_eq!(budget.give_back_deleted(&[deleted], "cache cleanup").unwrap().bytes, written_here);
        assert_eq!(used(&lib), unattributed, "the unrelated charge stays");
    }

    /// Every resumed run adds its own bytes to the record of the same partial file: two resumes and the run that finishes the file
    /// leave one record, and deleting the blob gives back exactly what was charged - not a byte more, none left behind.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_download_resumed_twice_records_the_sum_of_all_runs() {
        let srv = TestServer::start().await;
        let bytes = data(16 * MIB, 48);
        srv.put("o/r", "twice.bin", bytes.clone());
        srv.set_mode(|m| m.throttle = Some(Duration::from_millis(12)));
        let d = tempfile::tempdir().unwrap();
        let lib = library(&d);
        let budget = Budget::new(lib.root(), 64 * MIB as u64);
        let mut seen = 0u64;
        for (round, target) in [(1u64, 2 * MIB as u64), (2, 6 * MIB as u64)] {
            let sink = Arc::new(CollectSink::default());
            let dl = Downloader::with_budget(lib.clone(), cfg(&[&srv.url]), sink.clone(), Some(budget.clone())).unwrap();
            let h = dl.start(request("o/r", "twice.bin", &bytes)).unwrap();
            wait_for(|| sink.events().iter().any(|e| e.bytes_done >= target), "the round's bytes").await;
            tokio::time::sleep(Duration::from_millis(120)).await;
            h.abort();
            let _ = h.wait().await;
            drop(dl);
            let now = used(&lib);
            assert!(now > seen, "round {round} counted nothing (was {seen}, now {now})");
            let paths = budget.charged_paths().unwrap();
            assert_eq!(paths.len(), 1, "one partial file carries the charges: {paths:?}");
            assert!(paths[0].0.starts_with("downloads/") && paths[0].0.ends_with(".part"), "{}", paths[0].0);
            assert_eq!(paths[0].1, now, "the partial file is recorded with every byte charged so far");
            seen = now;
        }
        assert!(seen < bytes.len() as u64, "the two aborted runs wrote only part of it: {seen}");
        srv.set_mode(|m| m.throttle = None);
        let out = Downloader::with_budget(lib.clone(), cfg(&[&srv.url]), Arc::new(NullSink), Some(budget.clone())).unwrap().download(request("o/r", "twice.bin", &bytes)).await.unwrap();
        assert!(out.resumed_bytes > 0);
        let total = used(&lib);
        assert!(total > seen, "the finishing run's bytes are added to what the resumes charged");
        assert_eq!(budget.charged_paths().unwrap(), vec![(key(&lib, &out.blob), total)], "one record, on the blob, with every charged byte");
        assert_eq!(budget.dead_records().unwrap().count, 0, "no record is left on a part that is gone");
        let blob = out.blob.clone();
        let deleted = plinth_runtime::budget::Deleted { path: blob, freed: bytes.len() as u64 };
        // the ledger counts bytes written, so a chunk that a resume wrote again is charged again: the file on disk is 16 MiB,
        // the record may be more, and the delete gives back what the disk really freed
        let refund = budget.give_back_deleted(&[deleted], "cache cleanup").unwrap().bytes;
        assert_eq!(refund, bytes.len() as u64, "the blob gives back every byte it holds");
        assert_eq!(used(&lib), total - refund, "only the chunks a resume wrote twice stay counted");
    }

    /// An unrelated charge with no path record (another step's, or an older build's) is never given back by deleting a blob: the
    /// refund is what the blob was charged, and the rest stays counted.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_unattributed_charge_is_not_refunded_by_deleting_a_blob() {
        let srv = TestServer::start().await;
        let bytes = data(3 * MIB, 49);
        srv.put("o/r", "a.bin", bytes.clone());
        let d = tempfile::tempdir().unwrap();
        let lib = library(&d);
        let budget = Budget::new(lib.root(), 64 * MIB as u64);
        let dl = Downloader::with_budget(lib.clone(), cfg(&[&srv.url]), Arc::new(NullSink), Some(budget.clone())).unwrap();
        let out = dl.download(request("o/r", "a.bin", &bytes)).await.unwrap();
        add_unattributed(&lib, 5 * MIB as u64);
        assert_eq!(used(&lib), bytes.len() as u64 + 5 * MIB as u64);
        let blob = out.blob.clone();
        let deleted = plinth_runtime::budget::Deleted { path: blob, freed: bytes.len() as u64 };
        assert_eq!(budget.give_back_deleted(&[deleted], "cache cleanup").unwrap().bytes, bytes.len() as u64);
        assert_eq!(used(&lib), 5 * MIB as u64, "the unattributed charge stays");
        assert!(budget.charged_paths().unwrap().is_empty(), "nothing claims those bytes");
    }
}