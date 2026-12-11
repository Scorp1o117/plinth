use std::{collections::BTreeMap, sync::Arc};

use plinth_engines::{GpuFacts, GpuVendor};
use plinth_hub::{gguf::builder::{GgufBuilder, V}, repo::TreeEntry};
use plinth_runtime::{progress::NullSink, DownloadRequest, Downloader, DownloaderConfig, HardwareProfile};
use tokio::{io::{AsyncReadExt, AsyncWriteExt}, net::TcpListener};

use plinth_engines::basalt::native_pack;

use super::*;
use crate::real::{hubmap, library};

const REV: &str = "df3612e336d400ab7b7b28ca6d2b6dc9778a5fc6";
const OLD_REV: &str = "feb45d323a97520240d06cf65211e10315ae6b17";
const PACK: &str = "quant A/twin.strata";
const OTHER: &str = "quant B/twin.strata";
const PROJECTOR: &str = "quant A/model-Vision.strata";
const GGUF: &str = "model-Q4_0.gguf";

fn fixture_files() -> BTreeMap<String, Vec<u8>> {
    let base = || GgufBuilder::new().kv("general.architecture", V::Str("llama".into()))
        .kv("llama.context_length", V::U32(4096)).kv("llama.embedding_length", V::U32(256))
        .kv("llama.block_count", V::U32(2)).kv("llama.feed_forward_length", V::U32(512))
        .kv("llama.attention.head_count", V::U32(8)).kv("llama.attention.head_count_kv", V::U32(4));
    let mut files = BTreeMap::from([
        (GGUF.into(), base().tensor("blk.0.attn_q.weight", &[256, 256], 2).build(4096)),
        ("mmproj-F16.gguf".into(), b"projector".to_vec()),
        (PROJECTOR.into(), b"STRATA\0\x01projector".to_vec()),
        ("quant A/model-MTP.strata".into(), b"STRATA\0\x01drafter".to_vec()),
    ]);
    for (file, pack) in [(PACK, b"STRATA\0\x01first".as_slice()), (OTHER, b"STRATA\0\x01second")] {
        let dir = file.rsplit_once('/').unwrap().0;
        files.insert(file.into(), pack.to_vec());
        files.insert(format!("{dir}/{}", qwen4::NATIVE_PLE.file_name()), base().tensor(qwen4::PLE_TENSOR, &[256, 256], 2).build(128));
        for p in qwen4::NATIVE_TOKENIZER { files.insert(format!("{dir}/{}", p.name), b"{}".to_vec()); }
    }
    files
}

fn device() -> HardwareFacts {
    HardwareFacts { ram_total_bytes: 32 << 30, ram_free_bytes: None, gpus: vec![GpuFacts {
        name: "RTX 5070 Ti fixture".into(), vendor: GpuVendor::Nvidia, vram_total_mib: 16 * 1024, vram_free_mib: None,
        compute_capability: Some((12, 0)), driver_version: Some("621.47".into()),
    }] }
}

async fn server() -> String {
    let files = Arc::new(fixture_files());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let files = files.clone();
            tokio::spawn(async move {
                let mut request = Vec::new();
                let mut chunk = [0; 4096];
                while !request.ends_with(b"\r\n\r\n") {
                    let Ok(n) = socket.read(&mut chunk).await else { return };
                    if n == 0 { return; }
                    request.extend_from_slice(&chunk[..n]);
                }
                let request = String::from_utf8_lossy(&request);
                let path = request.split_whitespace().nth(1).unwrap_or("");
                let mut status = "200 OK";
                let mut range_header = String::new();
                let historical = path.contains(OLD_REV);
                let data = if path.starts_with("/api/models/") && path.contains("/tree/") && (path.contains(REV) || historical) {
                    let name = path.split('/').nth(4).unwrap_or("");
                    let tree: Vec<_> = if name == "basalt" {
                        vec![json!({"type":"file","path":format!("sub/{}",native_pack::FILE),"size":native_pack::SIZE_BYTES,"lfs":{"oid":native_pack::SHA256,"size":native_pack::SIZE_BYTES}})]
                    } else {
                        files.iter().filter(|(p, _)| match name {
                            "gguf" => p.as_str() == GGUF || p.as_str() == "mmproj-F16.gguf",
                            "strata" => p.as_str() != GGUF && p.as_str() != "mmproj-F16.gguf",
                            _ => true,
                        }).map(|(p, b)| {
                            let bytes = payload(p, b, historical);
                            json!({"type":"file","path":p,"size":bytes.len(),"lfs":{"oid":sha256_bytes(&bytes),"size":bytes.len()}})
                        }).collect()
                    };
                    serde_json::to_vec(&tree).unwrap()
                } else if path.starts_with("/api/models/") && !path.contains("/tree/") {
                    json!({"sha": if historical { OLD_REV } else { REV }}).to_string().into_bytes()
                } else if let Some((_, file)) = path.split_once(&format!("/resolve/{}/", if historical { OLD_REV } else { REV }))
                    .or_else(|| path.split_once("/resolve/main/")) {
                    let file = percent_encoding::percent_decode_str(file).decode_utf8_lossy();
                    let bytes = payload(&file, files.get(file.as_ref()).expect("fixture requested an exact path"), historical);
                    if let Some(range) = request.lines().find_map(|l| l.strip_prefix("range: bytes=")) {
                        let (start, end) = range.trim().split_once('-').unwrap();
                        let start = start.parse::<usize>().unwrap();
                        let end = end.parse::<usize>().unwrap_or(bytes.len() - 1).min(bytes.len() - 1);
                        status = "206 Partial Content";
                        range_header = format!("Content-Range: bytes {start}-{end}/{}\r\n", bytes.len());
                        bytes[start..=end].to_vec()
                    } else { bytes.into_owned() }
                } else {
                    status = "404 Not Found";
                    Vec::new()
                };
                let header = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\n{range_header}Connection: close\r\n\r\n", data.len());
                let _ = socket.write_all(header.as_bytes()).await;
                let _ = socket.write_all(&data).await;
            });
        }
    });
    url
}

fn payload<'a>(path: &str, bytes: &'a [u8], historical: bool) -> std::borrow::Cow<'a, [u8]> {
    if path == GGUF && historical {
        let mut old = bytes.to_vec();
        *old.last_mut().unwrap() = 42;
        return std::borrow::Cow::Owned(old);
    }
    std::borrow::Cow::Borrowed(bytes)
}

fn app(dir: &Path, url: &str) -> Arc<App> {
    let app = Arc::new(App::for_test(dir));
    app.settings.lock().unwrap().endpoints = vec![url.into()];
    app.settings.lock().unwrap().active_library = Some(dir.to_path_buf());
    let profile: HardwareProfile = serde_json::from_value(json!({
        "gpus": [{"name":"RTX 5070 Ti fixture","vendor":"nvidia","integrated":false,"vram_total_mib":16384,
            "driver_version":"621.47","compute_capability":"12.0","source":"nvidia_smi"}],
        "volumes":[], "notes":[], "probe_ms":0, "summary":{"gpu_class":"high_end","tips":[],"storage":[]}
    })).unwrap();
    *app.hw.lock().unwrap() = Some(Arc::new(profile));
    app
}

#[tokio::test]
async fn public_links_keep_basalt_strata_and_gguf_cards_and_select_the_exact_inline_path() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path(), &server().await);
    for (repo, count) in [("basalt", 1), ("strata", 4), ("gguf", 1), ("mixed", 5)] {
        let cards = hubmap::search(&app, &format!("https://huggingface.co/test/{repo}"), "").await.unwrap();
        let files = cards[0]["files"].as_array().unwrap();
        assert_eq!(files.len(), count, "{repo}: {files:?}");
        if repo == "basalt" { assert_eq!(files[0]["native_engine"], "basalt"); }
        if repo == "gguf" { assert_eq!(files[0]["name"], GGUF); }
        if matches!(repo, "mixed" | "strata") {
            assert_eq!(files.iter().filter(|f| f["native_engine"] == "strata" && f["verdict"]["level"] != "unsupported").count(), 2);
            assert!(files.iter().any(|f| f["name"] == PROJECTOR && f["verdict"]["level"] == "unsupported"));
        }
    }
    let inline = hubmap::search(&app, &format!("https://huggingface.co/test/mixed/blob/{REV}/quant%20B/twin.strata?download=true"), "").await.unwrap();
    assert_eq!(inline[0]["selected_file"], OTHER);
    assert_eq!(inline[0]["files"][0]["name"], GGUF);
    let folder = hubmap::search(&app, "https://huggingface.co/test/mixed/tree/main/quant%20B", "").await.unwrap();
    assert_eq!(folder[0]["selected_file"], OTHER);
    assert_eq!(folder[0]["files"][0]["name"], GGUF);
    inspect_strata(&app, "test/mixed", REV, OTHER).await.unwrap();
    assert!(inspect_strata(&app, "test/mixed", REV, GGUF).await.is_err());
    assert!(support(&app, dir.path(), &HardwareFacts::default(), PACK, EngineId::Strata).is_err());
    let wrong_digest: TreeEntry = serde_json::from_value(json!({"type":"file","path":native_pack::FILE,"size":native_pack::SIZE_BYTES,
        "lfs":{"oid":"0000000000000000000000000000000000000000000000000000000000000000","size":native_pack::SIZE_BYTES}})).unwrap();
    let (rep, _) = hubmap::probe_cached(&app, "test/basalt").await.unwrap();
    // a .basalt pack whose digest is not a published one is still Basalt's to run: it is imported as it is (the card and the
    // plan call it unverified), and the Hub's own SHA-256 is what the download is checked against
    let listed = plinth_hub::repo::files_from_tree(vec![wrong_digest]);
    let unverified = candidate(&rep, &listed[0]).expect("an unpublished .basalt pack stays importable");
    assert_eq!(unverified.engine, EngineId::Basalt);
    assert_eq!(unverified.files.len(), 1, "a Basalt pack is the whole model");
    // a file that is not a .basalt pack is not a Basalt model
    let not_a_pack: TreeEntry = serde_json::from_value(json!({"type":"file","path":"sub/notes.txt","size":12,
        "lfs":{"oid":"0000000000000000000000000000000000000000000000000000000000000001","size":12}})).unwrap();
    let listed = plinth_hub::repo::files_from_tree(vec![not_a_pack]);
    assert!(candidate(&rep, &listed[0]).is_err());
}

#[tokio::test]
async fn staged_companions_publish_together_and_reopen_the_selected_native_model() {
    let t = tempfile::tempdir().unwrap();
    let url = server().await;
    let app = app(t.path(), &url);
    let repo = "test/mixed";
    let (report, _) = hubmap::probe_cached(&app, repo).await.unwrap();
    let lib = Library::open(t.path()).unwrap();
    let ctl = TaskCtl::default();
    let dl = Downloader::new(lib.clone(), DownloaderConfig { endpoints: vec![url], space_reserve_bytes: 0, ..Default::default() }, Arc::new(NullSink)).unwrap();
    let parallel = Downloader::new(Library::open(t.path()).unwrap(), DownloaderConfig::default(), Arc::new(NullSink)).unwrap();
    for file in [OTHER, PACK] {
        let stage = lib.download_stage().unwrap();
        let pack = candidate(&report, &report.native_packs.iter().find(|p| p.file.path == file).unwrap().file).ok().unwrap();
        let mut outcomes = Vec::new();
        for r in pack.files {
            let req = DownloadRequest { repo: repo.into(), revision: REV.into(), file: r.path.clone(), expected_size: Some(r.size), expected_sha256: r.sha256.clone(), preferred_source: None };
            let handle = dl.start_staged(req.clone(), &stage).unwrap();
            assert!(parallel.start_staged(req, &stage).is_err());
            outcomes.push(handle.wait().await.unwrap());
        }
        assert!(ready_path(t.path(), repo, REV, file).is_none());
        if file == PACK {
            // Cancellation between the last file and commit does not add a library row.
            ctl.cancelled.store(true, std::sync::atomic::Ordering::SeqCst);
            assert!(publish(&app, &lib, stage.path(), repo, REV, file, outcomes.clone(), &device(), &ctl).is_err());
            assert!(ready_path(t.path(), repo, REV, file).is_none());
            ctl.cancelled.store(false, std::sync::atomic::Ordering::SeqCst);
        }
        let path = publish(&app, &lib, stage.path(), repo, REV, file, outcomes, &device(), &ctl).map_err(|e| e.english()).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), fixture_files()[file]);
    }
    let rows = library::list(t.path());
    assert_eq!(rows.len(), 2);
    let reopened = ready_path(t.path(), repo, REV, PACK).unwrap();
    assert_eq!(library::find_model_path(t.path(), repo, PACK), Some(reopened.clone()));
    assert!(ready_path(t.path(), repo, REV, "twin.strata").is_none());
    let engine_lib = plinth_engines::Library::new(t.path());
    let models = plinth_engines::manage::list_library_models(&engine_lib);
    assert_eq!(models.len(), 2, "the PLE GGUF files are companions");
    let model_id = models.iter().find(|m| m.id.ends_with(PACK)).unwrap().id.as_str();
    let resolved = plinth_engines::modelmeta::resolve_launch(&engine_lib, model_id, None, false).unwrap();
    assert_eq!(resolved.engine, EngineId::Strata);
    assert_eq!(resolved.model_path, reopened);
    let model = qeng::model_files(&reopened).map_err(|e| e.english()).unwrap();
    assert!(model.facts.has_per_layer_token_embd);
    assert_eq!(model.companions.len(), 4);
    let ple = qwen4::native_ple(&model);
    std::fs::remove_file(&ple).unwrap();
    assert!(ready_path(t.path(), repo, REV, PACK).is_none());
    assert_eq!(library::list(t.path()).len(), 1);

    let stage = lib.download_stage().unwrap();
    let pack = candidate(&report, &report.native_packs.iter().find(|p| p.file.path == PACK).unwrap().file).ok().unwrap();
    let mut outcomes = Vec::new();
    for r in pack.files {
        let req = DownloadRequest { repo: repo.into(), revision: REV.into(), file: r.path.clone(), expected_size: Some(r.size), expected_sha256: r.sha256.clone(), preferred_source: None };
        outcomes.push(dl.start_staged(req, &stage).unwrap().wait().await.unwrap());
    }
    let id = format!("{repo}@{REV}:{PACK}");
    let other_id = format!("{repo}@{REV}:{OTHER}");
    let ple_hash = &outcomes[1].sha256;
    let receipt = model_dir(&lib, repo, REV, PACK).unwrap().join(MANIFEST_FILE);
    let old_manifest = std::fs::read(&receipt).unwrap();
    let old_weights = std::fs::read(&reopened).unwrap();
    // Simulate an index missing one entry for this model, while another variant still references it.
    let mut cas = lib.open_cas().unwrap();
    assert!(cas.entry(ple_hash).unwrap().manifests.contains(&other_id));
    cas.remove_refs(&id, [ple_hash.as_str()]).unwrap();
    let refs = |lib: &Library| lib.open_cas().unwrap().index().blobs.iter()
        .map(|(sha, e)| (sha.clone(), e.manifests.clone())).collect::<BTreeMap<_, _>>();
    let before = refs(&lib);
    assert!(before.values().any(|r| r.contains(&id)));
    // A later companion obstructed by an unrelated directory causes a rollback after the PLE is linked.
    let last = model.companions.last().unwrap();
    let backup = last.with_extension("kept");
    std::fs::rename(last, &backup).unwrap();
    std::fs::create_dir(last).unwrap();
    let failed = publish(&app, &lib, stage.path(), repo, REV, PACK, outcomes.clone(), &device(), &ctl).unwrap_err();
    assert!(failed.english().contains("is not a regular model file"), "{}", failed.english());
    assert!(!ple.exists(), "the newly linked companion was rolled back");
    assert!(last.is_dir() && backup.is_file());
    assert_eq!(std::fs::read(&receipt).unwrap(), old_manifest);
    assert_eq!(std::fs::read(&reopened).unwrap(), old_weights);
    assert_eq!(refs(&lib), before, "keep pre-existing references of both variants");

    std::fs::remove_dir(last).unwrap();
    std::fs::rename(&backup, last).unwrap();
    let repaired = publish(&app, &lib, stage.path(), repo, REV, PACK, outcomes.clone(), &device(), &ctl).map_err(|e| e.english()).unwrap();
    assert_eq!(ready_path(t.path(), repo, REV, PACK), Some(repaired.clone()));
    assert_eq!(std::fs::read(&repaired).unwrap(), old_weights);
    assert_eq!(std::fs::read(&receipt).unwrap(), old_manifest);
    let after = refs(&lib);
    assert!(after[ple_hash].contains(&id) && after[ple_hash].contains(&other_id));
    assert_eq!(library::list(t.path()).len(), 2);
}

#[tokio::test]
async fn native_stage_watchdog_counts_growth_but_not_verified_cas_links() {
    use plinth_runtime::budget::{Budget, BudgetError};
    use plinth_runtime::DownloadPlacement;
    use std::time::Duration;

    let t = tempfile::tempdir().unwrap();
    let lib = Library::open(t.path()).unwrap();
    let files = fixture_files();
    let cached = &files[GGUF];
    let cap = 2048;
    assert!(cached.len() as u64 > cap);
    let seed = t.path().join("seed.gguf");
    fs::write(&seed, cached).unwrap();
    let hash = sha256_bytes(cached);
    let blob = lib.open_cas().unwrap().import(&seed, &ImportOptions {
        copy: CopyPolicy::forbid(), expect_sha256: Some(hash.clone()), manifest: None,
    }).unwrap().blob;

    let budget = Budget::new(t.path(), cap);
    let dl = Downloader::with_budget(lib.clone(), DownloaderConfig {
        endpoints: vec![server().await], space_reserve_bytes: 0, ..Default::default()
    }, Arc::new(NullSink), Some(budget.clone())).unwrap();
    let ctl = Arc::new(TaskCtl::default());
    let _watch = qeng::watch_budget(t.path().to_path_buf(), ctl.clone(), budget.clone()).await;
    let stage = lib.download_stage().unwrap();
    let request = |revision: &str, file: &str, bytes: &[u8]| DownloadRequest {
        repo: "test/mixed".into(), revision: revision.into(), file: file.into(),
        expected_size: Some(bytes.len() as u64), expected_sha256: Some(sha256_bytes(bytes)),
        preferred_source: None,
    };
    let hit = dl.start_staged(request(REV, GGUF, cached), &stage).unwrap().wait().await.unwrap();
    assert_eq!(hit.placement, DownloadPlacement::AlreadyInStore);
    assert_eq!(hit.blob, blob);
    let tokenizer = "quant A/tokenizer/generation_config.json";
    let body = &files[tokenizer];
    let new = dl.start_staged(request(REV, tokenizer, body), &stage).unwrap().wait().await.unwrap();
    assert_eq!(new.placement, DownloadPlacement::Stored);
    assert_eq!(budget.used().unwrap(), body.len() as u64);
    assert_eq!(budget.charged_paths().unwrap().len(), 1);
    assert_eq!(fs::read(&new.materialized).unwrap(), *body);
    let digest_cache = fs::metadata(plinth_runtime::digests::cache_path(t.path())).unwrap().len();

    // An ordinary file in the same stage must still be seen by the real watchdog.
    fs::write(stage.path().join("unmetered"), [0u8; 32]).unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while ctl.written.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await.unwrap();
    assert_eq!(ctl.written.load(Ordering::SeqCst), digest_cache + 32);
    assert!(!ctl.cancelled.load(Ordering::SeqCst));

    // A real transfer still needs a reservation for its own content.
    let old = payload(GGUF, cached, true);
    let err = dl.start_staged(request(OLD_REV, GGUF, &old), &stage).unwrap().wait().await.unwrap_err();
    assert!(matches!(err, Error::Budget(BudgetError::Exceeded { needed, remaining, .. })
        if needed == old.len() as u64 && remaining == cap - body.len() as u64));

    // Even a previously registered path counts once it names newly written bytes.
    fs::remove_file(&hit.materialized).unwrap();
    fs::write(&hit.materialized, cached).unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !ctl.cancelled.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await.unwrap();
    assert!(ctl.guard_hit.load(Ordering::SeqCst));
    assert_eq!(ctl.written.load(Ordering::SeqCst), cached.len() as u64 + digest_cache + 32);
    assert_eq!(fs::read(blob).unwrap(), *cached);
    assert_eq!(budget.used().unwrap(), body.len() as u64);
}

#[tokio::test]
async fn historical_gguf_link_downloads_and_resolves_the_selected_commit() {
    use crate::real::prepare::{download_request, gguf_selection};

    let t = tempfile::tempdir().unwrap();
    let url = server().await;
    let app = app(t.path(), &url);
    let repo = "test/mixed";
    let link = format!("https://huggingface.co/{repo}/blob/{OLD_REV}/{GGUF}");
    let cards = hubmap::search(&app, &link, "").await.unwrap();
    let card = &cards[0];
    let file = card["selected_file"].as_str().unwrap();
    let row = card["files"].as_array().unwrap().iter().find(|r| r["name"] == file).unwrap();
    assert_eq!(file, GGUF);
    assert_eq!(row["revision"], OLD_REV);
    let (old, _) = hubmap::probe_cached_revision(&app, repo, row["revision"].as_str().unwrap()).await.unwrap();
    let (main, _) = hubmap::probe_cached(&app, repo).await.unwrap();
    let (historic, pinned_revision) = gguf_selection(&old, file, true).unwrap();
    let (ordinary, ordinary_revision) = gguf_selection(&main, file, false).unwrap();
    assert!(gguf_selection(&old, "missing.gguf", true).is_err());
    assert_ne!(historic.files[0].sha256, ordinary.files[0].sha256);
    assert_eq!(pinned_revision, OLD_REV);
    assert_eq!(ordinary_revision, "main");

    let lib = Library::open(t.path()).unwrap();
    let dl = Downloader::new(lib, DownloaderConfig { endpoints: vec![url], space_reserve_bytes: 0, ..Default::default() }, Arc::new(NullSink)).unwrap();
    let first = &historic.files[0];
    let historic_path = dl.download(download_request(repo, &pinned_revision, &first.path, first.size, first.sha256.clone(), None)).await.unwrap().materialized;
    // A historical-only cache must not satisfy an unpinned launch, even through the name and default fallbacks.
    for selection in [file, "Q4_0", "missing.gguf", ""] {
        assert!(library::find_model_path(t.path(), repo, selection).is_none(), "historical-only lookup for {selection:?}");
    }
    assert_eq!(library::find_pinned_model_path(t.path(), repo, OLD_REV, file), Some(historic_path.clone()));
    assert!(library::list(t.path()).iter().any(|row| row["revision"] == OLD_REV && row["files"][0]["name"] == file));

    let first = &ordinary.files[0];
    let main_path = dl.download(download_request(repo, &ordinary_revision, &first.path, first.size, first.sha256.clone(), None)).await.unwrap().materialized;
    let pinned = library::find_pinned_model_path(t.path(), repo, OLD_REV, file).unwrap();
    assert_eq!(pinned, historic_path);
    assert_eq!(std::fs::read(&pinned).unwrap(), payload(file, &fixture_files()[file], true).as_ref());
    let unpinned = library::find_model_path(t.path(), repo, file).unwrap();
    assert_eq!(unpinned, main_path);
    assert_eq!(std::fs::read(&unpinned).unwrap(), fixture_files()[file]);
    assert!(library::find_pinned_model_path(t.path(), repo, REV, file).is_none());
    assert_eq!(qeng::model_files(&pinned).map_err(|e| e.english()).unwrap().first(), pinned);

    std::fs::remove_file(&main_path).unwrap();
    assert!(library::find_model_path(t.path(), repo, file).is_none(), "a missing main file cannot resolve to history");
    assert_eq!(library::find_pinned_model_path(t.path(), repo, OLD_REV, file), Some(pinned));
}
