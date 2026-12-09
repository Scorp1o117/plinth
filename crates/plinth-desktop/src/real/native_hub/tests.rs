use std::{collections::BTreeMap, sync::Arc};

use plinth_engines::{GpuFacts, GpuVendor};
use plinth_hub::{gguf::builder::{GgufBuilder, V}, repo::TreeEntry};
use plinth_runtime::{progress::NullSink, DownloadRequest, Downloader, DownloaderConfig, HardwareProfile};
use tokio::{io::{AsyncReadExt, AsyncWriteExt}, net::TcpListener};

use super::*;
use crate::real::{hubmap, library};

const REV: &str = "df3612e336d400ab7b7b28ca6d2b6dc9778a5fc6";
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
                let data = if path.starts_with("/api/models/") && path.contains(&format!("/tree/{REV}?")) {
                    let name = path.split('/').nth(4).unwrap_or("");
                    let tree: Vec<_> = if name == "basalt" {
                        vec![json!({"type":"file","path":format!("sub/{}",native_pack::FILE),"size":native_pack::SIZE_BYTES,"lfs":{"oid":native_pack::SHA256,"size":native_pack::SIZE_BYTES}})]
                    } else {
                        files.iter().filter(|(p, _)| match name {
                            "gguf" => p.as_str() == GGUF || p.as_str() == "mmproj-F16.gguf",
                            "strata" => p.as_str() != GGUF && p.as_str() != "mmproj-F16.gguf",
                            _ => true,
                        }).map(|(p, b)| json!({"type":"file","path":p,"size":b.len(),"lfs":{"oid":sha256_bytes(b),"size":b.len()}})).collect()
                    };
                    serde_json::to_vec(&tree).unwrap()
                } else if path.starts_with("/api/models/") && !path.contains("/tree/") {
                    json!({"sha": REV}).to_string().into_bytes()
                } else if let Some((_, file)) = path.split_once(&format!("/resolve/{REV}/")) {
                    let file = percent_encoding::percent_decode_str(file).decode_utf8_lossy();
                    let bytes = files.get(file.as_ref()).expect("fixture requested an exact path");
                    if let Some(range) = request.lines().find_map(|l| l.strip_prefix("range: bytes=")) {
                        let (start, end) = range.trim().split_once('-').unwrap();
                        let start = start.parse::<usize>().unwrap();
                        let end = end.parse::<usize>().unwrap_or(bytes.len() - 1).min(bytes.len() - 1);
                        status = "206 Partial Content";
                        range_header = format!("Content-Range: bytes {start}-{end}/{}\r\n", bytes.len());
                        bytes[start..=end].to_vec()
                    } else { bytes.clone() }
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
        "lfs":{"oid":"75c5399dafda59944137ffc470882b0e9fb006957697ee32deadefb84ed36edf","size":native_pack::SIZE_BYTES}})).unwrap();
    let (rep, _) = hubmap::probe_cached(&app, "test/basalt").await.unwrap();
    assert!(candidate(&rep, &plinth_hub::repo::files_from_tree(vec![wrong_digest])[0]).is_err());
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
        let stage = tempfile::tempdir_in(lib.downloads_dir()).unwrap();
        let pack = candidate(&report, &report.native_packs.iter().find(|p| p.file.path == file).unwrap().file).ok().unwrap();
        let mut outcomes = Vec::new();
        for r in pack.files {
            let req = DownloadRequest { repo: repo.into(), revision: REV.into(), file: r.path.clone(), expected_size: Some(r.size), expected_sha256: r.sha256.clone() };
            let handle = dl.start_staged(req.clone(), stage.path()).unwrap();
            assert!(parallel.start_staged(req, stage.path()).is_err());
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
    std::fs::remove_file(qwen4::native_ple(&model)).unwrap();
    assert!(ready_path(t.path(), repo, REV, PACK).is_none());
    assert_eq!(library::list(t.path()).len(), 1);
}
