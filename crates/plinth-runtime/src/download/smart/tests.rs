mod cross;
use super::*;
use crate::download::{Downloader, SourceOrder};
use crate::progress::CollectSink;
use crate::Library;
use std::sync::Arc;

#[path = "../../../tests/common/mod.rs"]
mod common;
use common::{data, sha256_hex, TestServer};

const PATH: &str = "sub/model-1.gguf";
const SECOND: &str = "sub/model-2.gguf";

struct Pair {
    servers: [TestServer; 2],
    cfg: DownloaderConfig,
    client: Client,
    selector: Selector,
    req: DownloadRequest,
}

impl Pair {
    async fn new() -> Self {
        let servers = [TestServer::start().await, TestServer::start().await];
        let cfg = DownloaderConfig {
            endpoints: servers.iter().map(|s| s.url.clone()).collect(),
            smart_source_files: vec![PATH.into(), SECOND.into()],
            space_reserve_bytes: 0,
            ..Default::default()
        };
        let bytes = data(SAMPLE + 123, 7);
        let mut req = DownloadRequest::new("o/r", PATH);
        req.expected_sha256 = Some(sha256_hex(&bytes));
        req.expected_size = Some(bytes.len() as u64);
        for s in &servers {
            s.put("o/r", PATH, bytes.clone());
            s.put("o/r", SECOND, bytes.clone());
        }
        let client = remote::build_client(&cfg.http).unwrap();
        Self {
            servers,
            cfg,
            client,
            selector: Selector::default(),
            req,
        }
    }

    async fn pick(&self, req: &DownloadRequest) -> Option<Decision> {
        let (_tx, mut rx) = watch::channel(Control::Run);
        self.selector
            .choose(&self.cfg, &self.client, req, &self.cfg.source_plan(), &mut rx)
            .await
    }
}

#[tokio::test]
async fn fast_first_bytes_do_not_hide_slow_throughput_and_shards_share_one_race() {
    let pair = Pair::new().await;
    pair.servers[0].set_mode(|m| m.throttle = Some(Duration::from_millis(90)));
    let mut second = pair.req.clone();
    second.file = SECOND.into();
    let (a, b) = tokio::join!(pair.pick(&pair.req), pair.pick(&second));
    let (a, b) = (a.unwrap(), b.unwrap());
    assert!(a.swap && b.swap);
    assert!([a.code, b.code].contains(&Code::SmartSourceCached));
    assert!([a.code, b.code].contains(&Code::SmartSourceFaster));
    for server in &pair.servers {
        assert_eq!(server.requests(), 2);
        assert_eq!(server.served(), SAMPLE);
        assert_eq!(server.range_starts(), [0]);
        assert!(server.auth_headers().iter().all(Option::is_none));
    }
    assert_eq!(LIST_LIMIT + SAMPLE, 256 * 1024);
    second.expected_sha256 = Some("f".repeat(64));
    assert!(!pair.pick(&second).await.unwrap().swap);
    assert_eq!(pair.servers[1].requests(), 2);
    pair.selector.cache.lock().await.as_mut().unwrap().at -= TTL;
    assert!(pair.pick(&pair.req).await.unwrap().swap);
    assert_eq!(pair.servers[1].requests(), 4);
}

#[tokio::test]
async fn mismatched_path_size_or_digest_stops_both_before_range() {
    for mismatch in 0..3 {
        let pair = Pair::new().await;
        let server = &pair.servers[1];
        match mismatch {
            0 => server.state.files.lock().unwrap().clear(),
            1 => server.put("o/r", PATH, data(SAMPLE + 124, 7)),
            _ => server.put("o/r", PATH, data(SAMPLE + 123, 8)),
        }
        let d = pair.pick(&pair.req).await.unwrap();
        assert!(!d.swap && d.alternate.is_none());
        assert_eq!(d.code, Code::SmartSourceFallback);
        assert!(pair.servers.iter().all(|s| s.range_starts().is_empty()));
    }
}

#[tokio::test]
async fn ignored_range_aborts_at_headers_and_invalid_206_never_wins() {
    for mode in 0..4 {
        let pair = Pair::new().await;
        pair.servers[0].set_mode(|m| m.throttle = Some(Duration::from_secs(5)));
        pair.servers[1].set_mode(|m| match mode {
            0 => {
                m.ignore_range = true;
                m.throttle = Some(Duration::from_secs(5));
            }
            1 => m.range_end = Some(SAMPLE),
            2 => m.omit_length = true,
            _ => m.range_limit = Some(512),
        });
        let d = tokio::time::timeout(Duration::from_secs(1), pair.pick(&pair.req))
            .await
            .unwrap()
            .unwrap();
        assert!(!d.swap && d.alternate.is_none());
        assert_eq!(d.code, Code::SmartSourceFallback);
    }
}

#[tokio::test]
async fn one_deadline_and_negative_cache_cover_both_slow_mirrors() {
    let pair = Pair::new().await;
    for server in &pair.servers {
        server.set_mode(|m| m.throttle = Some(Duration::from_secs(10)));
    }
    let start = Instant::now();
    for _ in 0..2 {
        assert_eq!(pair.pick(&pair.req).await.unwrap().code, Code::SmartSourceFallback);
    }
    assert!(start.elapsed() >= DEADLINE && start.elapsed() < DEADLINE + Duration::from_secs(1));
    assert!(pair.servers.iter().all(|s| s.requests() == 2 && s.served() == 65536));
}

#[tokio::test]
async fn cancellation_and_pause_drop_inflight_requests_without_caching() {
    for signal in [Control::Cancel, Control::Pause] {
        let pair = Pair::new().await;
        pair.servers[0].set_mode(|m| m.throttle = Some(Duration::from_secs(10)));
        let (tx, mut rx) = watch::channel(Control::Run);
        let plan = pair.cfg.source_plan();
        let interrupt = async {
            while pair.servers[0].served() == 0 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            tx.send(signal).unwrap();
        };
        let pick = pair.selector.choose(&pair.cfg, &pair.client, &pair.req, &plan, &mut rx);
        let result = tokio::time::timeout(Duration::from_secs(1), async { tokio::join!(interrupt, pick) })
            .await
            .unwrap();
        assert!(result.1.is_none() && pair.selector.cache.lock().await.is_none());
    }
}

#[tokio::test]
async fn explicit_proxy_is_used_and_no_third_source_is_probed() {
    let mut pair = Pair::new().await;
    let third = TestServer::start().await;
    let proxy = TestServer::start().await;
    proxy.set_mode(|m| m.status = Some(502));
    pair.cfg.endpoints.push(third.url.clone());
    pair.cfg.http.proxy = Some(proxy.url.clone());
    pair.client = remote::build_client(&pair.cfg.http).unwrap();
    assert_eq!(pair.pick(&pair.req).await.unwrap().code, Code::SmartSourceFallback);
    assert_eq!(proxy.requests(), 2);
    assert!(pair.servers.iter().all(|s| s.requests() == 0));
    assert_eq!(third.requests(), 0);
}

#[tokio::test]
async fn manual_private_unpinned_and_cross_registry_plans_never_probe() {
    let mut pair = Pair::new().await;
    let original = pair.cfg.clone();
    for n in 0..9 {
        pair.cfg = original.clone();
        let mut req = pair.req.clone();
        match n {
            0 => pair.cfg.smart_source_files.clear(),
            1 => pair.cfg.http.token = Some("fake".into()),
            2 => pair.cfg.http.modelscope_token = Some("fake".into()),
            3 => req.expected_sha256 = None,
            4 => req.expected_size = None,
            5 => req.file = "config.json".into(),
            6 => req.preferred_source = Some(SourceKind::ModelScope),
            7 => pair.cfg.endpoints[1].push_str("?token=fixture"),
            _ => {
                pair.cfg.source_order = SourceOrder::HuggingFaceFirst;
                pair.cfg.modelscope_endpoints = vec![pair.cfg.endpoints.pop().unwrap()];
            }
        }
        assert!(pair.pick(&req).await.is_none());
    }
    assert!(pair.servers.iter().all(|s| s.requests() == 0));
}

#[tokio::test]
async fn small_download_and_local_reuse_bypass_the_comparison() {
    let pair = Pair::new().await;
    let temp = tempfile::tempdir().unwrap();
    let sink = Arc::new(CollectSink::default());
    let dl = Downloader::with_budget(Library::open(temp.path()).unwrap(), pair.cfg, sink.clone(), None).unwrap();
    let out = dl.download(pair.req.clone()).await.unwrap();
    assert!(out.verified);
    assert_eq!(out.endpoint.as_deref(), Some(pair.servers[0].url.as_str()));
    let out = dl.download(pair.req).await.unwrap();
    assert_eq!(out.placement, crate::DownloadPlacement::AlreadyInStore);
    assert_eq!((pair.servers[0].requests(), pair.servers[1].requests()), (1, 0));
}

#[tokio::test]
async fn download_uses_winning_mirror_but_never_writes_sample_bytes_or_changes_order() {
    let pair = Pair::new().await;
    pair.servers[0].set_mode(|m| m.throttle = Some(Duration::from_millis(100)));
    let temp = tempfile::tempdir().unwrap();
    let sink = Arc::new(CollectSink::default());
    let mut dl = Downloader::with_budget(Library::open(temp.path()).unwrap(), pair.cfg.clone(), sink.clone(), None).unwrap();
    // Exercise the production transfer, with the size threshold reduced only for this tiny fixture.
    Arc::get_mut(&mut dl.inner).unwrap().smart.min_remaining = SAMPLE as u64;
    let out = dl.download(pair.req.clone()).await.unwrap();
    assert!(out.verified);
    assert_eq!(out.resumed_bytes, 0);
    assert_eq!(out.endpoint.as_deref(), Some(pair.servers[1].url.as_str()));
    assert_eq!(pair.servers[0].served(), SAMPLE);
    assert_eq!(pair.servers[1].served(), SAMPLE + out.size as usize);
    assert_eq!(pair.servers[1].range_starts(), [0, 0]);
    assert!(sink
        .events()
        .iter()
        .any(|p| p.message.as_ref().is_some_and(|m| m.code == Code::SmartSourceFaster)
            && p.endpoint == out.endpoint
            && p.bytes_done == 0));
    assert_eq!(dl.inner.cfg.endpoints, pair.cfg.endpoints);
    *dl.inner.smart.cache.lock().await = None;
    assert_eq!(
        dl.download(pair.req).await.unwrap().placement,
        crate::DownloadPlacement::AlreadyInStore
    );
    assert_eq!((pair.servers[0].requests(), pair.servers[1].requests()), (2, 3));
}

#[tokio::test]
async fn sustained_slow_transfer_switches_once_and_the_next_shard_keeps_the_verified_peer() {
    let pair = Pair::new().await;
    let temp = tempfile::tempdir().unwrap();
    let sink = Arc::new(CollectSink::default());
    let mut dl = Downloader::with_budget(Library::open(temp.path()).unwrap(), pair.cfg.clone(), sink.clone(), None).unwrap();
    Arc::get_mut(&mut dl.inner).unwrap().smart.min_remaining = SAMPLE as u64;
    let (first, second) = (&pair.servers[0], &pair.servers[1]);
    second.set_mode(|m| m.throttle = Some(Duration::from_millis(100)));
    let (_tx, mut rx) = watch::channel(Control::Run);
    let plan = pair.cfg.source_plan();
    let d = dl
        .inner
        .smart
        .choose(&pair.cfg, &pair.client, &pair.req, &plan, &mut rx)
        .await
        .unwrap();
    assert!(!d.swap && d.alternate.is_some());
    second.set_mode(|m| m.throttle = None);
    first.set_mode(|m| m.throttle = Some(Duration::from_secs(20)));
    let task = dl.start(pair.req.clone()).unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while first.served() == SAMPLE {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    tokio::time::pause();
    for _ in 0..2 {
        tokio::time::advance(Duration::from_secs(6)).await;
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;
    }
    tokio::time::resume();
    let out = tokio::time::timeout(Duration::from_secs(3), task.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(out.verified);
    assert_eq!(out.endpoint.as_deref(), Some(second.url.as_str()));
    assert!(sink
        .events()
        .iter()
        .any(|p| p.message.as_ref().is_some_and(|m| m.code == Code::SmartSourceSlow)));
    let mut next = pair.req.clone();
    next.file = SECOND.into();
    let cached = dl
        .inner
        .smart
        .choose(&pair.cfg, &pair.client, &next, &plan, &mut rx)
        .await
        .unwrap();
    assert!(cached.swap && cached.alternate.is_none());
    assert_eq!((first.requests(), second.requests()), (3, 3));
}

#[tokio::test]
async fn different_sample_bytes_disqualify_even_identical_listings() {
    let mut pair = Pair::new().await;
    pair.cfg.source_order = SourceOrder::ModelScopeOnly;
    pair.cfg.modelscope_endpoints = pair.cfg.endpoints.clone();
    for (i, s) in pair.servers.iter().enumerate() {
        s.ms_put("o/r", PATH, data(SAMPLE + 123, 7));
        s.put_ms("o/r", PATH, data(SAMPLE + 123, 7 + i as u64));
    }
    assert_eq!(pair.pick(&pair.req).await.unwrap().code, Code::SmartSourceFallback);
}

#[tokio::test]
async fn modelscope_mirrors_use_their_own_listing_and_resolve_paths() {
    let mut pair = Pair::new().await;
    pair.cfg.source_order = SourceOrder::ModelScopeOnly;
    pair.cfg.modelscope_endpoints = pair.cfg.endpoints.clone();
    for s in &pair.servers {
        s.ms_put("o/r", PATH, data(SAMPLE + 123, 7));
        s.put_ms("o/r", PATH, data(SAMPLE + 123, 7));
    }
    pair.servers[1].set_mode(|m| m.throttle = Some(Duration::from_millis(80)));
    assert_eq!(pair.pick(&pair.req).await.unwrap().code, Code::SmartSourceOrder);
    assert!(pair.servers.iter().all(|s| s.served() == SAMPLE));
}

#[tokio::test(start_paused = true)]
async fn transient_slowdowns_reset_before_switching() {
    let mut slow = Slow::new(0, Duration::from_millis(40));
    for (bytes, expected) in [(0, false), (8 << 20, false), (8 << 20, false), (8 << 20, true)] {
        tokio::time::advance(Duration::from_secs(5)).await;
        assert_eq!(slow.sustained(bytes), expected);
    }
}
