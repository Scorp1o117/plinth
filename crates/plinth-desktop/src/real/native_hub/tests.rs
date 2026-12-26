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

#[test]
fn ninfer_entry_collects_only_its_own_continuation_parts() {
    let f = |p: &str| RepoFile { path: p.into(), size: 10, sha256: Some("a".repeat(64)) };
    let text = f("packs/text.ninfer");
    let engram = f("packs/engram.ninfer");
    let files = vec![
        text.clone(), f("packs/text.ninfer.part-0002"), f("packs/text.ninfer.part-0001"),
        f("packs/text.ninfer.part-"), f("packs/text.ninfer.conversion.json"), f("packs/text.ninfer.v2.part-0001"),
        engram.clone(), f("packs/engram.ninfer.part-0001"),
    ];
    let parts = |entry: &RepoFile| ninfer_parts(&files, entry).into_iter().map(|f| f.path.clone()).collect::<Vec<_>>();
    assert_eq!(parts(&text), vec!["packs/text.ninfer.part-0001", "packs/text.ninfer.part-0002"]);
    assert_eq!(parts(&engram), vec!["packs/engram.ninfer.part-0001"]);
    assert!(parts(&f("packs/single.ninfer")).is_empty());
}

fn ninfer_directory(part_name: &str, entry_payload: u64, part_payload: u64, optional_metadata: bool) -> Vec<u8> {
    let mut directory = json!({
        "components": {"text": {"config": {}}},
        "objects": [{"id": "weights", "kind": "resource", "encoding": "raw", "offset": 0,
                     "bytes": entry_payload + part_payload}],
        "bindings": {}, "uses": [],
        "files": [{"path": null, "payload_bytes": entry_payload}, {"path": part_name, "payload_bytes": part_payload}]
    });
    if optional_metadata {
        directory["metadata"] = json!({"producer": "future-v9", "note": "unknown optional block"});
        directory["future_option"] = json!({"anything": [1, 2, 3]});
    }
    serde_json::to_vec(&directory).unwrap()
}

fn ninfer_files(part_name: &str, entry_truncated: bool, optional_metadata: bool) -> (Vec<RepoFile>, BTreeMap<String, Vec<u8>>) {
    let salt = *b"0123456789abcdef";
    let json = ninfer_directory(part_name, 64, 32, optional_metadata);
    let json_len = json.len() as u64;
    let start = ninfer::directory_payload_start(json_len).unwrap() as usize;
    let mut entry = vec![0u8; if entry_truncated { start } else { start + 64 }];
    entry[..8].copy_from_slice(b"NINFER\0\x03");
    entry[8..16].copy_from_slice(&json_len.to_le_bytes());
    entry[16..32].copy_from_slice(&salt);
    entry[32..32 + json.len()].copy_from_slice(&json);
    if !entry_truncated {
        entry[start..].fill(7);
    }
    let mut part = vec![0u8; 4096 + 32];
    part[..8].copy_from_slice(b"NINPRT\0\x03");
    part[8..16].copy_from_slice(&1u64.to_le_bytes());
    part[16..32].copy_from_slice(&salt);
    part[4096..].fill(9);
    let files = BTreeMap::from([
        ("packs/demo.ninfer".to_string(), entry),
        (format!("packs/{part_name}"), part),
    ]);
    let listed = files.iter().map(|(path, bytes)| RepoFile {
        path: path.clone(), size: bytes.len() as u64, sha256: Some(sha256_bytes(bytes)),
    }).collect();
    (listed, files)
}

async fn ninfer_server(files: BTreeMap<String, Vec<u8>>) -> String {
    let files = Arc::new(files);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let files = files.clone();
            tokio::spawn(async move {
                let mut request = Vec::new();
                let mut chunk = [0u8; 4096];
                while !request.ends_with(b"\r\n\r\n") {
                    let Ok(n) = socket.read(&mut chunk).await else { return };
                    if n == 0 { return; }
                    request.extend_from_slice(&chunk[..n]);
                }
                let request = String::from_utf8_lossy(&request);
                let path = request.split_whitespace().nth(1).unwrap_or("");
                let mut status = "200 OK";
                let mut range_header = String::new();
                let data = if let Some((_, file)) = path.split_once(&format!("/resolve/{REV}/"))
                    .or_else(|| path.split_once("/resolve/main/"))
                {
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

#[tokio::test]
async fn ninfer_inspection_accepts_declared_sibling_names_and_matches_the_pack_reader() {
    if !loopback_isolated("ninfer_inspection_accepts_declared_sibling_names_and_matches_the_pack_reader") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let (listed, bytes) = ninfer_files("demo.part", false, true);
    let app = app(dir.path(), &ninfer_server(bytes.clone()).await);
    let inspected = inspect_ninfer(&app, "test/demo", REV, "packs/demo.ninfer", &listed).await.unwrap();
    assert_eq!(inspected.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), vec!["packs/demo.ninfer", "packs/demo.part"],
        "a valid pack with unfamiliar optional metadata is accepted and its non-.part-NNNN continuation is found");
    // The local pack reader must see the exact same file set; publication compares downloads to this.
    let stage = dir.path().join("stage");
    std::fs::create_dir_all(stage.join("packs")).unwrap();
    for (path, data) in &bytes { std::fs::write(stage.join(path), data).unwrap(); }
    let model = qeng::model_files(&stage.join("packs/demo.ninfer")).unwrap();
    let local: Vec<String> = model.shards.iter().map(|p| p.strip_prefix(&stage).unwrap().to_string_lossy().replace('\\', "/")).collect();
    assert_eq!(local, inspected.iter().map(|f| f.path.clone()).collect::<Vec<_>>());
}

#[tokio::test]
async fn ninfer_inspection_rejects_a_full_header_with_a_truncated_or_missing_payload() {
    if !loopback_isolated("ninfer_inspection_rejects_a_full_header_with_a_truncated_or_missing_payload") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    // Header JSON is complete, but neither the aligned entry payload nor the declared continuation is present.
    let (mut listed, bytes) = ninfer_files("demo.part", true, false);
    listed[1].size = (4096 + 32) as u64;
    assert_eq!(listed[0].size as usize, 4096, "the full JSON header is present before the aligned payload boundary");
    let app1 = app(dir.path(), &ninfer_server(bytes).await);
    let err = inspect_ninfer(&app1, "test/demo", REV, "packs/demo.ninfer", &listed).await.unwrap_err();
    assert!(err.contains("truncated"), "{err}");
    // A declared continuation missing from the repository listing fails during inspection, before any transfer.
    let (full_list, bytes) = ninfer_files("missing.part", false, false);
    let only_entry = vec![full_list[0].clone()];
    let app2 = app(dir.path(), &ninfer_server(bytes).await);
    let err = inspect_ninfer(&app2, "test/demo", REV, "packs/demo.ninfer", &only_entry).await.unwrap_err();
    assert!(err.contains("does not contain it"), "{err}");
}

#[tokio::test]
async fn ninfer_ngram_tables_are_refused_as_standalone_models() {
    if !loopback_isolated("ninfer_ngram_tables_are_refused_as_standalone_models") { return; }
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path(), &server().await);
    let (cached, _) = hubmap::probe_cached(&app, "test/strata").await.unwrap();
    let mut report = (*cached).clone();
    report.revision = REV.to_string();
    let table = RepoFile { path: "packs/demo.ngram-q8.ninfer".into(), size: 10, sha256: Some("a".repeat(64)) };
    report.repo_files = vec![table.clone()];
    let err = match candidate(&report, &table) { Err(e) => e, Ok(_) => panic!("an override table is not a standalone model") };
    let detail = err.params.get("detail").and_then(Value::as_str).unwrap_or("");
    assert!(detail.contains("optional NInfer table override"), "{detail:?}");
}

#[tokio::test]
async fn strata_candidate_validates_companions_before_path_hints() {
    if !loopback_isolated("strata_candidate_validates_companions_before_path_hints") { return; }
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path(), &server().await);
    let (cached, _) = hubmap::probe_cached(&app, "test/strata").await.unwrap();
    let mut report = (*cached).clone();
    report.revision = REV.to_string();
    report.repo = "Inkling/repo".into();
    let file = |path: &str| RepoFile { path: path.into(), size: 10, sha256: Some("a".repeat(64)) };
    let pack = file("Inkling/model.strata");
    let mut complete = vec![pack.clone(), file(&format!("Inkling/{}", qwen4::NATIVE_PLE.file_name()))];
    for tokenizer in qwen4::NATIVE_TOKENIZER {
        complete.push(file(&format!("Inkling/{}", tokenizer.name)));
    }
    report.repo_files = complete.clone();
    let got = candidate(&report, &pack).expect("a complete Qwen4 package stays accepted in a misleading directory");
    assert_eq!(got.files.len(), 1 + 1 + qwen4::NATIVE_TOKENIZER.len());

    report.repo_files = vec![pack.clone()];
    let err = candidate(&report, &pack).err().expect("missing companions are refused");
    let detail = err.params.get("detail").and_then(Value::as_str).unwrap_or("");
    assert!(detail.contains("may indicate") && detail.contains("Inkling 2") && detail.contains(qwen4::NATIVE_PLE.file_name()), "{detail:?}");

    let ambiguous = file("Inkling/Qwen4-Inkling.strata");
    report.repo_files = vec![ambiguous.clone()];
    let err = candidate(&report, &ambiguous).err().expect("missing companions are refused");
    let detail = err.params.get("detail").and_then(Value::as_str).unwrap_or("");
    assert!(detail.starts_with("Strata requires ") && !detail.contains("may indicate"), "{detail:?}");
    report.repo_files = std::iter::once(ambiguous.clone())
        .chain(complete.into_iter().skip(1))
        .collect();
    assert!(candidate(&report, &ambiguous).is_ok(), "the ambiguous name does not block a complete set");
}

fn device() -> HardwareFacts {
    HardwareFacts { ram_total_bytes: 32 << 30, ram_free_bytes: None, gpus: vec![GpuFacts {
        name: "RTX 5070 Ti fixture".into(), vendor: GpuVendor::Nvidia, vram_total_mib: 16 * 1024, vram_free_mib: None,
        compute_capability: Some((12, 0)), driver_version: Some("621.47".into()), uuid: None,
    }]}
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

/// These tests speak to a fake Hub on loopback, but the downloader and hub clients inherit the runner's
/// system proxy when no proxy is configured (issue #83 keeps that for real networks). A proxy the runner
/// exported must not decide whether a loopback fixture is reachable, so each test below runs its body in
/// a child of itself: once with every inherited proxy variable removed, and once with a synthetic loopback
/// proxy configured. Both children get `NO_PROXY=127.0.0.1,localhost`; the second run is what proves the
/// bypass, and a runner's real proxy value is never read or reused. Returns `true` in the child, where the
/// body runs; the parent does nothing after the two child runs.
fn loopback_isolated(test: &str) -> bool {
    const CHILD: &str = "PLINTH_TEST_NATIVE_HUB_LOOPBACK_CHILD";
    const PROXY_VARS: [&str; 6] = ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "http_proxy", "https_proxy", "all_proxy"];
    const NO_PROXY_VARS: [&str; 2] = ["NO_PROXY", "no_proxy"];
    if std::env::var_os(CHILD).is_some() {
        return true;
    }
    let name = format!("real::native_hub::tests::{test}");
    // A loopback address nothing listens on: the proxy case must fail if the bypass is ever lost, and no
    // request can leave this machine either way.
    let synthetic_proxy = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a free loopback port");
        format!("http://{}", listener.local_addr().unwrap())
    };
    for case in ["no proxy", "synthetic loopback proxy"] {
        let mut command = std::process::Command::new(std::env::current_exe().expect("the test binary has a path"));
        command.arg(&name).arg("--exact").arg("--test-threads=1").arg("--nocapture").env(CHILD, case);
        for name in PROXY_VARS {
            command.env_remove(name);
        }
        for name in NO_PROXY_VARS {
            command.env_remove(name);
        }
        command.env("NO_PROXY", "127.0.0.1,localhost").env("no_proxy", "127.0.0.1,localhost");
        if case.contains("synthetic") {
            for name in PROXY_VARS {
                command.env(name, &synthetic_proxy);
            }
        }
        let output = command.output().unwrap_or_else(|e| panic!("could not run {name} with {case}: {e}"));
        let stdout = String::from_utf8_lossy(&output.stdout);
        // A filter that matches nothing also exits 0, so the child must say it ran exactly this test.
        assert!(output.status.success() && stdout.contains("running 1 test") && stdout.contains("1 passed; 0 failed"),
            "{name} failed with {case} ({:?})\nstdout:\n{stdout}\nstderr:\n{}",
            output.status, String::from_utf8_lossy(&output.stderr));
    }
    false
}

#[tokio::test]
async fn public_links_keep_basalt_strata_and_gguf_cards_and_select_the_exact_inline_path() {
    if !loopback_isolated("public_links_keep_basalt_strata_and_gguf_cards_and_select_the_exact_inline_path") {
        return;
    }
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
    if !loopback_isolated("staged_companions_publish_together_and_reopen_the_selected_native_model") {
        return;
    }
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
    if !loopback_isolated("native_stage_watchdog_counts_growth_but_not_verified_cas_links") {
        return;
    }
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
    if !loopback_isolated("historical_gguf_link_downloads_and_resolves_the_selected_commit") {
        return;
    }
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
    // The row's own revision and file are the ask the parameters editor makes (#279): the exact folder the download
    // wrote must answer through the ordinary resolver too, and its header is what the probe reads.
    assert_eq!(library::find_model_path_at(t.path(), repo, Some(OLD_REV), file), Some(historic_path.clone()));
    let probe = library::library_probe(&app, repo, Some(OLD_REV), Some(file)).await.unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(probe["ctx_train"], 4096, "{probe}");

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

// The real downloader against a loopback Hub, then the exact ask the models page and the parameters editor make
// (issue #279): a commit-tagged GGUF download is read from the folder the listing gave that row, with its own header,
// while an unpinned ask still refuses a commit-only library and never takes `main`. The same file name at `main` and at
// a commit states two different long-context lengths, so a wrong or fallback answer is visible in `ctx_train`.
const SC_REPO: &str = "acme/twin";
const SC_MAIN_FILE: &str = "model-Q4_K_M.gguf";
const SC_PROJ: &str = "mmproj-F16.gguf";
const SC_QUANT: &str = "UD-Q4_K_XL/model-Q4_K_XL.gguf";
const SC_C1: &str = "0123456789abcdef0123456789abcdef01234567";
const SC_C2: &str = "89abcdef0123456789abcdef0123456789abcdef";
const SC_CQ: &str = "fedcba9876543210fedcba9876543210fedcba98";
const SC_C3: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SC_BAD: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const SC_MISSING: &str = "ffffffffffffffffffffffffffffffffffffffff";

fn sc_gguf(ctx: u32) -> Vec<u8> {
    GgufBuilder::new()
        .kv("general.architecture", V::Str("llama".into()))
        .kv("llama.context_length", V::U32(ctx))
        .kv("llama.embedding_length", V::U32(256))
        .kv("llama.block_count", V::U32(2))
        .kv("llama.feed_forward_length", V::U32(512))
        .kv("llama.attention.head_count", V::U32(8))
        .kv("llama.attention.head_count_kv", V::U32(4))
        .tensor("blk.0.attn_q.weight", &[256, 256], 2)
        .build(4096)
}

fn sc_projector() -> Vec<u8> {
    GgufBuilder::new()
        .kv("general.architecture", V::Str("clip".into()))
        .kv("clip.embedding_length", V::U32(256))
        .tensor("blk.0.attn_q.weight", &[256, 256], 2)
        .build(512)
}

fn sc_files(rev: &str) -> Vec<(String, Vec<u8>)> {
    match rev {
        "main" => vec![(SC_MAIN_FILE.into(), sc_gguf(32_768)), (SC_PROJ.into(), sc_projector())],
        SC_C1 => vec![(SC_MAIN_FILE.into(), sc_gguf(1_048_576)), (SC_PROJ.into(), sc_projector())],
        SC_C2 => vec![(SC_MAIN_FILE.into(), sc_gguf(2_048))],
        SC_CQ => vec![(SC_QUANT.into(), sc_gguf(8_192))],
        _ => vec![],
    }
}

fn sc_payload(rev: &str, file: &str) -> Option<Vec<u8>> {
    sc_files(rev).into_iter().find(|(p, _)| p == file).map(|(_, b)| b)
}

async fn sc_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut request = Vec::new();
                let mut chunk = [0; 4096];
                while !request.ends_with(b"\r\n\r\n") {
                    let Ok(n) = socket.read(&mut chunk).await else { return };
                    if n == 0 { return; }
                    request.extend_from_slice(&chunk[..n]);
                }
                let request = String::from_utf8_lossy(&request);
                let path = request.split_whitespace().nth(1).unwrap_or("").to_string();
                let base = path.split('?').next().unwrap_or("");
                let mut status = "200 OK";
                let mut range_header = String::new();
                let data: Vec<u8> = if let Some(rev) = base.strip_prefix("/api/models/acme/twin/tree/") {
                    serde_json::to_vec(&sc_files(rev).iter().map(|(p, b)| json!({
                        "type": "file", "path": p, "size": b.len(),
                        "lfs": { "oid": sha256_bytes(b), "size": b.len() }
                    })).collect::<Vec<_>>()).unwrap()
                } else if base == "/api/models/acme/twin" {
                    serde_json::to_vec(&json!({ "sha": "main" })).unwrap()
                } else if let Some((rev, file)) = base.split_once("/resolve/").and_then(|(_, rest)| rest.split_once('/')) {
                    let file = percent_encoding::percent_decode_str(file).decode_utf8_lossy();
                    match sc_payload(rev, &file) {
                        Some(bytes) => {
                            if let Some(range) = request.lines().find_map(|l| l.strip_prefix("range: bytes=")) {
                                let (start, end) = range.trim().split_once('-').unwrap();
                                let start = start.parse::<usize>().unwrap();
                                let end = end.parse::<usize>().unwrap_or(bytes.len() - 1).min(bytes.len() - 1);
                                status = "206 Partial Content";
                                range_header = format!("Content-Range: bytes {start}-{end}/{}\r\n", bytes.len());
                                bytes[start..=end].to_vec()
                            } else { bytes }
                        }
                        None => { status = "404 Not Found"; Vec::new() }
                    }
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

#[tokio::test]
async fn a_pinned_gguf_download_answers_its_row_and_never_main_or_another_library() {
    if !loopback_isolated("a_pinned_gguf_download_answers_its_row_and_never_main_or_another_library") {
        return;
    }
    use crate::real::prepare::download_request;

    plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
    let t = tempfile::tempdir().unwrap();
    let url = sc_server().await;
    let library = t.path().join("lib-a");
    let lib = Library::open(&library).unwrap();
    let dl = Downloader::new(lib, DownloaderConfig { endpoints: vec![url.clone()], space_reserve_bytes: 0, ..Default::default() }, Arc::new(NullSink)).unwrap();
    for (rev, file) in [("main", SC_MAIN_FILE), ("main", SC_PROJ), (SC_C1, SC_MAIN_FILE), (SC_C1, SC_PROJ), (SC_CQ, SC_QUANT)] {
        let bytes = sc_payload(rev, file).unwrap_or_else(|| panic!("{rev}/{file} is a fixture file"));
        let got = dl.download(download_request(SC_REPO, rev, file, bytes.len() as u64, Some(sha256_bytes(&bytes)), None)).await.unwrap();
        assert!(got.materialized.is_file(), "{rev}/{file} was downloaded");
    }

    let app = Arc::new(App::for_test(t.path()));
    app.settings.lock().unwrap().active_library = Some(library.clone());
    let base = library.join("models").join("acme").join("twin");
    let on_main = base.join("main");
    let on_c1 = base.join(SC_C1);
    let on_cq = base.join(SC_CQ);

    // The listing is the identity every ask must agree with: main has no revision, the commits have their own, and
    // each row's file id names its own folder (the projector of #290 stays with the revision that published it).
    let rows = library::list(&library);
    let row_for = |rev: Option<&str>| rows.iter().find(|r| r["repo"] == SC_REPO && if let Some(rev) = rev { r["revision"] == rev } else { r["revision"].is_null() }).cloned();
    let main_row = row_for(None).unwrap_or_else(|| panic!("the main row is listed: {rows:?}"));
    let c1_row = row_for(Some(SC_C1)).unwrap_or_else(|| panic!("the C1 row is listed: {rows:?}"));
    let cq_row = row_for(Some(SC_CQ)).unwrap_or_else(|| panic!("the Cq row is listed: {rows:?}"));
    let ids = |row: &Value| row["files"].as_array().unwrap().iter().map(|f| f["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert!(ids(&main_row).contains(&format!("{SC_REPO}/main/{SC_MAIN_FILE}")), "{main_row}");
    assert!(ids(&main_row).contains(&format!("{SC_REPO}/main/{SC_PROJ}")), "{main_row}");
    assert!(ids(&c1_row).contains(&format!("{SC_REPO}/{SC_C1}/{SC_MAIN_FILE}")), "{c1_row}");
    assert!(ids(&c1_row).contains(&format!("{SC_REPO}/{SC_C1}/{SC_PROJ}")), "{c1_row}");
    assert!(ids(&cq_row).contains(&format!("{SC_REPO}/{SC_CQ}/{SC_QUANT}")), "{cq_row}");
    let kind_of = |row: &Value, name: &str| row["files"].as_array().unwrap().iter().find(|f| f["name"] == name).map(|f| f["kind"].as_str().unwrap().to_string());
    assert_eq!(kind_of(&c1_row, SC_PROJ).as_deref(), Some("mmproj"), "{c1_row}");
    assert_eq!(kind_of(&main_row, SC_PROJ).as_deref(), Some("mmproj"), "{main_row}");

    // The exact revision the row states reads the file the real downloader wrote, and the quantisation subfolder is
    // the exact relative path the row lists.
    assert_eq!(library::find_model_path_at(&library, SC_REPO, Some(SC_C1), SC_MAIN_FILE), Some(on_c1.join(SC_MAIN_FILE)));
    assert_eq!(library::find_model_path_at(&library, SC_REPO, Some(SC_CQ), SC_QUANT), Some(on_cq.join("UD-Q4_K_XL").join("model-Q4_K_XL.gguf")));
    assert_eq!(library::find_model_path_at(&library, SC_REPO, None, SC_MAIN_FILE), Some(on_main.join(SC_MAIN_FILE)), "an unpinned ask still prefers main");
    assert_eq!(library::find_pinned_model_path(&library, SC_REPO, SC_C1, SC_MAIN_FILE), Some(on_c1.join(SC_MAIN_FILE)));

    // The row's own revision: 1M from the commit, 32K from main's same file name, whether main is asked by name or not.
    let pinned = library::library_probe(&app, SC_REPO, Some(SC_C1), Some(SC_MAIN_FILE)).await.unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(pinned["ctx_train"], 1_048_576, "{pinned}");
    assert_eq!(pinned["ctx_source"], "gguf_header", "{pinned}");
    assert_eq!(pinned["files"][0]["name"], SC_MAIN_FILE, "{pinned}");
    let main = library::library_probe(&app, SC_REPO, None, Some(SC_MAIN_FILE)).await.unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(main["ctx_train"], 32_768, "{main}");
    assert_eq!(library::library_probe(&app, SC_REPO, Some("main"), Some(SC_MAIN_FILE)).await.unwrap()["ctx_train"], 32_768);
    // The models page asks with no file named: C1 holds the model and its projector only, so its own model answers.
    let no_file = library::library_probe(&app, SC_REPO, Some(SC_C1), None).await.unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(no_file["ctx_train"], 1_048_576, "{no_file}");
    assert_eq!(no_file["files"][0]["name"], SC_MAIN_FILE, "{no_file}");
    let quant = library::library_probe(&app, SC_REPO, Some(SC_CQ), Some(SC_QUANT)).await.unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(quant["ctx_train"], 8_192, "{quant}");
    assert_eq!(quant["files"][0]["name"], "model-Q4_K_XL.gguf", "{quant}");
    assert_eq!(library::library_probe(&app, SC_REPO, Some(SC_CQ), None).await.unwrap()["ctx_train"], 8_192);
    // A pin that names a file it does not hold is refused, never answered with another file of the commit.
    assert!(library::library_probe(&app, SC_REPO, Some(SC_C1), Some("other-Q4_0.gguf")).await.is_err());
    assert_eq!(library::find_model_path_at(&library, SC_REPO, Some(SC_C1), "other-Q4_0.gguf"), None);

    // #290: the commit's own projector is the pairing a start would use, and it is the revision root's, not main's.
    let state = plinth_engines::vision::multimodal_state(&on_c1.join(SC_MAIN_FILE), None);
    assert!(state.understands_images && state.projector_present, "{state:?}");
    assert_eq!(state.projector.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_string()), Some(SC_PROJ.to_string()), "{state:?}");

    // A folder with a commit-shaped name and an invalid manifest is not a pack row and never answers for its commit:
    // the manifest decides the files, not the folder name (the existing native-pack validation stays in force).
    let suffix = &sha256_bytes(SC_MAIN_FILE.as_bytes())[..16];
    let bad = base.join(format!("{SC_BAD}-{suffix}"));
    std::fs::create_dir_all(&bad).unwrap();
    std::fs::write(bad.join(SC_MAIN_FILE), sc_gguf(512)).unwrap();
    std::fs::write(bad.join(plinth_runtime::library::MANIFEST_FILE), b"{not a manifest").unwrap();
    assert_eq!(library::find_model_path_at(&library, SC_REPO, Some(SC_BAD), SC_MAIN_FILE), None);
    assert_eq!(library::find_model_path_at(&library, SC_REPO, Some(SC_BAD), ""), None);
    assert!(library::library_probe(&app, SC_REPO, Some(SC_BAD), Some(SC_MAIN_FILE)).await.is_err());
    let after_bad = library::list(&library);
    assert_eq!(after_bad.iter().filter(|r| r["repo"] == SC_REPO).count(), 3, "an invalid pack manifest is not a row: {after_bad:?}");

    // A commit that was never here, then one replaced by a renamed folder: neither is answered from main or from the
    // folder that took its place, and the renamed folder answers only for its own name.
    assert_eq!(library::find_model_path_at(&library, SC_REPO, Some(SC_MISSING), SC_MAIN_FILE), None);
    assert!(library::library_probe(&app, SC_REPO, Some(SC_MISSING), Some(SC_MAIN_FILE)).await.is_err());
    std::fs::rename(&on_c1, base.join(SC_C3)).unwrap();
    assert_eq!(library::find_model_path_at(&library, SC_REPO, Some(SC_C1), SC_MAIN_FILE), None);
    assert!(library::library_probe(&app, SC_REPO, Some(SC_C1), Some(SC_MAIN_FILE)).await.is_err());
    let renamed = library::library_probe(&app, SC_REPO, Some(SC_C3), Some(SC_MAIN_FILE)).await.unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(renamed["ctx_train"], 1_048_576, "the renamed folder answers for its own name: {renamed}");

    // A second library keeps its own commits: a commit-only library answers only when its revision is asked.
    let library_b = t.path().join("lib-b");
    let lib_b = Library::open(&library_b).unwrap();
    let dl_b = Downloader::new(lib_b, DownloaderConfig { endpoints: vec![url], space_reserve_bytes: 0, ..Default::default() }, Arc::new(NullSink)).unwrap();
    let bytes = sc_payload(SC_C2, SC_MAIN_FILE).unwrap();
    dl_b.download(download_request(SC_REPO, SC_C2, SC_MAIN_FILE, bytes.len() as u64, Some(sha256_bytes(&bytes)), None)).await.unwrap();
    assert_eq!(library::find_model_path_at(&library, SC_REPO, Some(SC_C2), SC_MAIN_FILE), None, "lib-a does not hold lib-b's commit");
    assert_eq!(library::find_model_path_at(&library_b, SC_REPO, Some(SC_C1), SC_MAIN_FILE), None, "lib-b does not hold lib-a's commit");
    assert!(library::library_probe(&app, SC_REPO, Some(SC_C2), Some(SC_MAIN_FILE)).await.is_err(), "lib-a never answers lib-b's commit");
    app.settings.lock().unwrap().active_library = Some(library_b.clone());
    assert_eq!(library::find_model_path_at(&library_b, SC_REPO, None, SC_MAIN_FILE), None, "a commit-only library is not an unpinned answer (0.1.9's rule)");
    assert!(library::library_probe(&app, SC_REPO, None, Some(SC_MAIN_FILE)).await.is_err());
    assert!(library::library_probe(&app, SC_REPO, Some(SC_C1), Some(SC_MAIN_FILE)).await.is_err());
    let only = library::library_probe(&app, SC_REPO, Some(SC_C2), Some(SC_MAIN_FILE)).await.unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(only["ctx_train"], 2_048, "{only}");
    let only_state = plinth_engines::vision::multimodal_state(&library_b.join("models/acme/twin").join(SC_C2).join(SC_MAIN_FILE), None);
    assert!(!only_state.understands_images && !only_state.projector_present, "a commit-only download does not borrow main's projector: {only_state:?}");

    // An ask names folders of this library and nothing else, at the probe as at the resolver: a revision that is not
    // one folder name is refused, and a pinned ask with a path outside the folder is never answered from the folder.
    app.settings.lock().unwrap().active_library = Some(library.clone());
    for (revision, file) in [(Some(SC_C3), "../outside.gguf"), (Some(SC_C3), "..\\outside.gguf"), (Some(SC_C3), "C:\\outside.gguf")] {
        assert!(library::library_probe(&app, SC_REPO, revision, Some(file)).await.is_err(), "{revision:?}/{file} must not be answered");
        assert_eq!(library::find_model_path_at(&library, SC_REPO, revision, file), None);
    }
    for (revision, file) in [(Some("main/.."), SC_MAIN_FILE), (Some("C:\\Windows"), SC_MAIN_FILE), (Some(".."), SC_MAIN_FILE), (Some(""), SC_MAIN_FILE)] {
        assert!(library::library_probe(&app, SC_REPO, revision, Some(file)).await.is_err(), "{revision:?}/{file} must not be answered");
        assert_eq!(library::find_model_path_at(&library, SC_REPO, revision, file), None);
    }
    assert!(library::library_probe(&app, "acme/../twin", Some(SC_C3), Some(SC_MAIN_FILE)).await.is_err());
}
