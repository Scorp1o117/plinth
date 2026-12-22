use super::*;
use serde_json::json;
const HF: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const MS: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const MS_PATH: &str = "/models/o/r/resolve/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb/sub/model-1.gguf";
const MS_LIST: &str = "/api/v1/models/o/r/repo/files?Revision=bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb&Recursive=true";

async fn fixture(ms_authority: bool) -> Pair {
    let mut pair = Pair::new().await;
    let [hf, ms] = &pair.servers;
    pair.cfg.endpoints = vec![hf.url.clone()];
    pair.cfg.modelscope_endpoints = vec![ms.url.clone()];
    pair.cfg.source_order = if ms_authority {
        SourceOrder::ModelScopeFirst
    } else {
        SourceOrder::HuggingFaceFirst
    };
    pair.cfg.smart_authority = Some((pair.cfg.source_plan()[0].clone(), if ms_authority { MS } else { HF }.into()));
    let bytes = data(SAMPLE + 123, 7);
    let size = bytes.len();
    let sha = sha256_hex(&bytes);
    hf.state
        .metadata
        .lock()
        .unwrap()
        .insert("/api/models/o/r".into(), json!({"sha":HF,"private":false}));
    ms.state.metadata.lock().unwrap().insert(
        "/api/v1/models/o/r/revisions".into(),
        json!({"Code":200,"Data":{"RevisionMap":{"Branches":[{"Revision":"master","Sha":MS}]}}}),
    );
    let hf_files: Vec<_> = [PATH, SECOND]
        .iter()
        .map(|p| json!({"path":p,"type":"file","size":size,"lfs":{"size":size,"oid":sha}}))
        .collect();
    hf.state
        .metadata
        .lock()
        .unwrap()
        .insert(format!("/api/models/o/r/paths-info/{HF}"), json!(hf_files));
    ms.state.metadata.lock().unwrap().insert(
        MS_LIST.into(),
        json!({"Code":200,"Success":true,"Data":{"Files":[
            {"Path":PATH,"Type":"blob","Size":size,"Sha256":sha},
            {"Path":SECOND,"Type":"blob","Size":size,"Sha256":"f".repeat(64)}
        ]}}),
    );
    hf.state
        .files
        .lock()
        .unwrap()
        .insert(format!("/o/r/resolve/{HF}/{PATH}"), bytes.clone());
    ms.state.files.lock().unwrap().insert(MS_PATH.into(), bytes);
    pair
}

fn downloader(pair: &Pair, temp: &tempfile::TempDir) -> Downloader {
    let mut dl = Downloader::with_budget(
        Library::open(temp.path()).unwrap(),
        pair.cfg.clone(),
        Arc::new(CollectSink::default()),
        None,
    )
    .unwrap();
    Arc::get_mut(&mut dl.inner).unwrap().smart.min_remaining = SAMPLE as u64;
    dl
}

#[tokio::test]
async fn both_authorities_can_choose_the_faster_peer_at_its_own_commit() {
    for ms_authority in [false, true] {
        let mut pair = fixture(ms_authority).await;
        let third = TestServer::start().await;
        pair.cfg.endpoints.push(third.url.clone());
        let i = usize::from(ms_authority);
        pair.servers[i].set_mode(|m| m.throttle = Some(Duration::from_millis(100)));
        let temp = tempfile::tempdir().unwrap();
        let dl = downloader(&pair, &temp);
        let out = dl.download(pair.req.clone()).await.unwrap();
        assert!(out.verified);
        assert_eq!(out.endpoint.as_deref(), Some(pair.servers[1 - i].url.as_str()));
        assert_eq!(
            out.source.as_deref(),
            Some(if ms_authority { "huggingface" } else { "modelscope" })
        );
        assert_eq!(third.requests(), 0);
        for (server, pin) in pair.servers.iter().zip([HF, MS]) {
            assert!(server.auth_headers().iter().all(Option::is_none));
            assert!(server
                .state
                .log
                .lock()
                .unwrap()
                .iter()
                .filter(|(_, range)| range.is_some())
                .all(|(url, _)| url.contains(pin)));
        }
        assert_eq!(pair.servers[i].served(), SAMPLE);
        assert_eq!(pair.servers[1 - i].served(), SAMPLE + out.size as usize);
    }
}

#[tokio::test]
async fn same_name_missing_hash_wrong_digest_size_and_path_do_not_race() {
    for (key, value) in [
        ("Sha256", json!(null)),
        ("Sha256", json!("d".repeat(64))),
        ("Path", json!("other.gguf")),
        ("Size", json!(1)),
    ] {
        let pair = fixture(false).await;
        pair.servers[1].state.metadata.lock().unwrap().get_mut(MS_LIST).unwrap()["Data"]["Files"][0][key] = value;
        let d = pair.pick(&pair.req).await.unwrap();
        assert!(d.cross.is_none() && !d.swap && d.alternate.is_none());
        assert!(pair.servers.iter().all(|s| s.range_starts().is_empty()));
    }
}

#[tokio::test]
async fn cache_rechecks_each_shard_and_authority_pin() {
    let mut pair = fixture(false).await;
    assert!(pair.pick(&pair.req).await.unwrap().cross.is_some());
    let mut next = pair.req.clone();
    next.file = SECOND.into();
    assert!(pair.pick(&next).await.unwrap().cross.is_none());
    assert_eq!((pair.servers[0].requests(), pair.servers[1].requests()), (2, 3));
    pair.cfg.smart_authority.as_mut().unwrap().1 = "c".repeat(40);
    pair.servers[0].set_mode(|m| m.status = Some(404));
    assert!(pair.pick(&pair.req).await.unwrap().cross.is_none());
    assert_eq!(pair.servers[0].requests(), 3);
}

#[tokio::test]
async fn manual_locked_and_authenticated_do_not_probe_either_platform() {
    let mut pair = fixture(false).await;
    let cfg = pair.cfg.clone();
    for case in 0..6 {
        pair.cfg = cfg.clone();
        let mut req = pair.req.clone();
        match case {
            0 => req.preferred_source = Some(SourceKind::HuggingFace),
            1 => pair.cfg.source_order = SourceOrder::HuggingFaceOnly,
            2 => pair.cfg.http.modelscope_token = Some("fixture".into()),
            3 => pair.cfg.smart_source_files.clear(),
            4 => req.expected_sha256 = None,
            _ => pair.cfg.http.token = Some("fixture".into()),
        }
        assert!(pair.pick(&req).await.is_none());
    }
    assert!(pair.servers.iter().all(|s| s.requests() == 0));
}

#[tokio::test]
async fn redirected_peer_resumes_only_verified_ranges_after_disconnect() {
    let mut pair = fixture(false).await;
    pair.cfg.retries_per_endpoint = 0;
    let cdn = TestServer::start().await;
    cdn.put("o/r", PATH, data(SAMPLE + 123, 7));
    cdn.set_mode(|m| m.throttle = Some(Duration::from_millis(80)));
    pair.servers[1].redirect(MS_PATH, &format!("{}/o/r/resolve/main/{PATH}", cdn.url));
    pair.servers[0].set_mode(|m| m.budget = Some(SAMPLE + 65536));
    let temp = tempfile::tempdir().unwrap();
    let dl = downloader(&pair, &temp);
    let out = dl.download(pair.req.clone()).await.unwrap();
    assert!(out.verified);
    assert_eq!(out.source.as_deref(), Some("modelscope"));
    assert_eq!(out.endpoint.as_deref(), Some(pair.servers[1].url.as_str()));
    assert_eq!(cdn.range_starts(), [0, 65536]);
    assert!(cdn.auth_headers().iter().all(Option::is_none));
}

#[tokio::test]
async fn timeout_keeps_authority_and_no_second_mirror_race() {
    let mut pair = fixture(false).await;
    let extra = TestServer::start().await;
    pair.cfg.endpoints.push(extra.url.clone());
    pair.servers[1].set_mode(|m| m.throttle = Some(Duration::from_secs(10)));
    let start = Instant::now();
    let temp = tempfile::tempdir().unwrap();
    let dl = downloader(&pair, &temp);
    let init = start.elapsed();
    let out = dl.download(pair.req.clone()).await.unwrap();
    let total = start.elapsed();
    let download = total - init;
    assert!(
        out.verified,
        "download must verify the expected digest; init={} ms download={} ms total={} ms",
        init.as_millis(),
        download.as_millis(),
        total.as_millis()
    );
    assert!(
        total < Duration::from_secs(3),
        "timing: init={} ms download={} ms total={} ms",
        init.as_millis(),
        download.as_millis(),
        total.as_millis()
    );
    assert_eq!(out.source.as_deref(), Some("huggingface"));
    assert_eq!(extra.requests(), 0);
    assert_eq!(pair.servers[1].range_starts(), [0]);
}

#[tokio::test]
async fn failed_pair_keeps_pinned_mirror_for_resume() {
    let mut pair = fixture(false).await;
    let mirror = TestServer::start().await;
    pair.cfg.endpoints.push(mirror.url.clone());
    let path = format!("/o/r/resolve/{HF}/{PATH}");
    pair.cfg.retries_per_endpoint = 0;
    let bytes = pair.servers[0].state.files.lock().unwrap()[&path].clone();
    mirror.state.files.lock().unwrap().insert(path, bytes);
    for server in &pair.servers {
        server.set_mode(|m| m.budget = Some(SAMPLE));
    }
    let temp = tempfile::tempdir().unwrap();
    let dl = downloader(&pair, &temp);
    let out = dl.download(pair.req.clone()).await.unwrap();
    assert!(out.verified);
    assert_eq!(out.endpoint, Some(mirror.url.clone()));
}

#[tokio::test]
async fn hf_only_pins_metadata_samples_and_transfer_without_changing_main_storage_key() {
    let mut pair = fixture(false).await;
    pair.cfg.source_order = SourceOrder::HuggingFaceOnly;
    let mirror = TestServer::start().await;
    pair.cfg.endpoints.push(mirror.url.clone());
    let hf = &pair.servers[0];
    *mirror.state.metadata.lock().unwrap() = hf.state.metadata.lock().unwrap().clone();
    *mirror.state.files.lock().unwrap() = hf.state.files.lock().unwrap().clone();
    let temp = tempfile::tempdir().unwrap();
    let dl = downloader(&pair, &temp);
    assert!(dl.download(pair.req.clone()).await.unwrap().verified);
    for server in [hf, &mirror] {
        assert!(server.requests() >= 2);
        assert!(server.state.log.lock().unwrap().iter().all(|(url, _)| url.contains(HF)));
    }
    assert_eq!(pair.servers[1].requests(), 0);
}
