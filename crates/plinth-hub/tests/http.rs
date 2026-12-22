//! HTTP behaviour of the client and the probe against a local fake Hugging Face server.
//!
//! The fake server speaks just enough HTTP/1.1 (one request per connection) to serve the tree API, the model
//! API and `resolve` with Range, and it can be told to fail, to ignore Range, or to paginate.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use plinth_hub::gguf::builder::{GgufBuilder, V};
use plinth_hub::registry::RepoApi;
use plinth_hub::remote::{read_gguf_header, read_safetensors_header};
use plinth_hub::{Hardware, HfClient, HubConfig, HubError, MsClient, ProbeOptions, Secret};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

// ---------------------------------------------------------------- fake server

#[derive(Debug, Clone)]
struct Request {
    path: String,
    /// `bytes=a-b` parsed to `(a, Some(b))`.
    range: Option<(u64, Option<u64>)>,
    authorization: Option<String>,
}

struct Response {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Response {
    fn json(v: serde_json::Value) -> Response {
        Response { status: 200, headers: vec![("content-type".into(), "application/json".into())], body: v.to_string().into_bytes() }
    }
    fn status(status: u16) -> Response {
        Response { status, headers: vec![], body: b"{}".to_vec() }
    }
}

/// Serve `data` like a file server: 206 for a Range, 200 for the whole file.
fn serve_file(data: &[u8], req: &Request, honour_range: bool) -> Response {
    match req.range {
        Some((a, b)) if honour_range => {
            let len = data.len() as u64;
            if a >= len {
                return Response { status: 416, headers: vec![("content-range".into(), format!("bytes */{len}"))], body: vec![] };
            }
            let end = b.map(|b| b.min(len - 1)).unwrap_or(len - 1);
            Response {
                status: 206,
                headers: vec![("content-range".into(), format!("bytes {a}-{end}/{len}"))],
                body: data[a as usize..=end as usize].to_vec(),
            }
        }
        _ => Response { status: 200, headers: vec![], body: data.to_vec() },
    }
}

type Handler = Arc<dyn Fn(&Request) -> Response + Send + Sync>;

struct Fake {
    url: String,
    log: Arc<Mutex<Vec<Request>>>,
}

impl Fake {
    async fn start(handler: impl Fn(&Request) -> Response + Send + Sync + 'static) -> Fake {
        let handler: Handler = Arc::new(handler);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let log = Arc::new(Mutex::new(Vec::new()));
        let log2 = log.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else { return };
                let handler = handler.clone();
                let log = log2.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 2048];
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        match sock.read(&mut tmp).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&tmp[..n]),
                        }
                    }
                    let text = String::from_utf8_lossy(&buf).to_string();
                    let mut lines = text.split("\r\n");
                    let first = lines.next().unwrap_or("");
                    let path = first.split(' ').nth(1).unwrap_or("/").to_string();
                    let mut req = Request { path, range: None, authorization: None };
                    for l in lines {
                        let Some((k, v)) = l.split_once(':') else { continue };
                        let v = v.trim();
                        match k.to_ascii_lowercase().as_str() {
                            "range" => {
                                if let Some(r) = v.strip_prefix("bytes=") {
                                    let (a, b) = r.split_once('-').unwrap_or((r, ""));
                                    req.range = Some((a.parse().unwrap_or(0), b.parse().ok()));
                                }
                            }
                            "authorization" => req.authorization = Some(v.to_string()),
                            _ => {}
                        }
                    }
                    log.lock().unwrap().push(req.clone());
                    let r = handler(&req);
                    let reason = match r.status {
                        200 => "OK",
                        206 => "Partial Content",
                        404 => "Not Found",
                        416 => "Range Not Satisfiable",
                        _ => "Status",
                    };
                    let mut head = format!("HTTP/1.1 {} {}\r\ncontent-length: {}\r\nconnection: close\r\n", r.status, reason, r.body.len());
                    for (k, v) in &r.headers {
                        head.push_str(&format!("{k}: {v}\r\n"));
                    }
                    head.push_str("\r\n");
                    let _ = sock.write_all(head.as_bytes()).await;
                    let _ = sock.write_all(&r.body).await;
                    let _ = sock.shutdown().await;
                });
            }
        });
        Fake { url, log }
    }

    fn requests(&self) -> Vec<Request> {
        self.log.lock().unwrap().clone()
    }
}

/// A URL where nothing listens (the port was free a moment ago).
async fn dead_endpoint() -> String {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    drop(l);
    url
}

fn config(endpoints: Vec<String>) -> HubConfig {
    // The machine may have a system proxy; local test servers must not go through it.
    std::env::set_var("NO_PROXY", "127.0.0.1,localhost");
    std::env::set_var("no_proxy", "127.0.0.1,localhost");
    HubConfig {
        endpoints,
        retries: 1,
        retry_backoff: Duration::from_millis(5),
        connect_timeout: Duration::from_secs(2),
        request_timeout: Duration::from_secs(10),
        ..HubConfig::default()
    }
}

// ---------------------------------------------------------------- fixtures

/// A small llama-architecture GGUF whose tokenizer table is large enough to need a second window.
fn llama_gguf(tokens: usize) -> Vec<u8> {
    let toks: Vec<String> = (0..tokens).map(|i| format!("token-number-{i:08}-padding-padding")).collect();
    let mut b = GgufBuilder::new()
        .kv("general.architecture", V::Str("llama".into()))
        .kv("general.name", V::Str("Tiny Llama".into()))
        .kv("general.file_type", V::U32(2))
        .kv("llama.context_length", V::U32(4096))
        .kv("llama.embedding_length", V::U32(256))
        .kv("llama.block_count", V::U32(2))
        .kv("llama.feed_forward_length", V::U32(512))
        .kv("llama.attention.head_count", V::U32(8))
        .kv("llama.attention.head_count_kv", V::U32(4))
        .kv("tokenizer.ggml.tokens", V::ArrStr(toks));
    b = b.tensor("token_embd.weight", &[256, 1000], 2).tensor("output_norm.weight", &[256], 0);
    for l in 0..2 {
        for (n, d) in [("attn_q", [256u64, 256]), ("attn_k", [256, 128]), ("attn_v", [256, 128]), ("attn_output", [256, 256]), ("ffn_gate", [256, 512]), ("ffn_up", [256, 512]), ("ffn_down", [512, 256])] {
            b = b.tensor(&format!("blk.{l}.{n}.weight"), &d, 2);
        }
    }
    b = b.tensor("output.weight", &[256, 1000], 2);
    b.build(4 << 20)
}

fn tree_entry(path: &str, size: usize) -> serde_json::Value {
    serde_json::json!({"type":"file","path":path,"size":size,"oid":"abc","lfs":{"oid":format!("{:064x}", size),"size":size}})
}

fn dyn_client(c: &HfClient) -> Arc<dyn RepoApi> {
    Arc::new(c.clone())
}

fn hw() -> Hardware {
    let mut h = Hardware::new(16.0, 32.0);
    h.compute_capability = Some((8, 9));
    h
}

// ---------------------------------------------------------------- tests

#[tokio::test]
async fn gguf_window_grows_and_bytes_are_counted() {
    let data = llama_gguf(40_000); // about 1.6 MB of tokens
    assert!(data.len() > 1 << 20);
    let d = data.clone();
    let fake = Fake::start(move |r| {
        if r.path.starts_with("/test/tiny/resolve/main/") {
            serve_file(&d, r, true)
        } else {
            Response::status(404)
        }
    })
    .await;
    let client = HfClient::new(config(vec![fake.url.clone()])).unwrap();
    let r = read_gguf_header(&dyn_client(&client), "test/tiny", "main", "tiny-Q4_0.gguf", None).await.unwrap();

    assert_eq!(r.windows, vec![1 << 20, 2 << 20], "1 MiB first, then doubled");
    assert_eq!(r.header.architecture(), Some("llama"));
    assert_eq!(r.file_size, Some(data.len() as u64));
    // Only the extra range is fetched on growth, never the first MiB again.
    let reqs = fake.requests();
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[0].range, Some((0, Some((1 << 20) - 1))));
    assert_eq!(reqs[1].range.unwrap().0, 1 << 20);
    // The counters equal the bytes that crossed the wire and never exceed the file.
    let u = client.usage();
    assert_eq!(u.bytes_read, r.bytes_received);
    assert_eq!(u.bytes_read, 2 << 20);
    assert_eq!(u.requests, 2);
}

#[tokio::test]
async fn server_that_ignores_range_still_gives_the_right_bytes() {
    let data = llama_gguf(100);
    let d = data.clone();
    let fake = Fake::start(move |r| serve_file(&d, r, false)).await;
    let client = HfClient::new(config(vec![fake.url.clone()])).unwrap();
    let got = client.read_range("test/tiny", "main", "x.gguf", 100, 50).await.unwrap();
    assert_eq!(got.bytes, data[100..150]);
    let r = read_gguf_header(&dyn_client(&client), "test/tiny", "main", "x.gguf", None).await.unwrap();
    assert_eq!(r.header.architecture(), Some("llama"));
}

#[tokio::test]
async fn falls_back_when_the_first_endpoint_is_down() {
    let fake = Fake::start(|r| {
        if r.path.starts_with("/api/models/test/tiny/tree/") {
            Response::json(serde_json::json!([tree_entry("a-Q4_0.gguf", 1000)]))
        } else {
            Response::status(404)
        }
    })
    .await;
    let dead = dead_endpoint().await;
    let client = HfClient::new(config(vec![dead.clone(), fake.url.clone()])).unwrap();
    let (files, endpoint) = client.list_files("test/tiny", "main").await.unwrap();
    assert_eq!(endpoint, fake.url);
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].sha256.as_deref(), Some(format!("{:064x}", 1000).as_str()));
    let u = client.usage();
    assert!(u.failed_attempts >= 2, "one try and one retry on the dead endpoint: {u:?}");

    // The dead endpoint is now skipped for the cooldown: the next request goes straight to the live one.
    let before = client.usage();
    client.list_files("test/tiny", "main").await.unwrap();
    let after = client.usage().since(before);
    assert_eq!(after.failed_attempts, 0);
    assert_eq!(after.requests, 1);
}

#[tokio::test]
async fn server_errors_are_retried_then_the_next_endpoint_is_used() {
    let hits = Arc::new(Mutex::new(0u32));
    let h = hits.clone();
    let flaky = Fake::start(move |_| {
        *h.lock().unwrap() += 1;
        Response::status(503)
    })
    .await;
    let good = Fake::start(|_| Response::json(serde_json::json!([tree_entry("m.gguf", 10)]))).await;
    let client = HfClient::new(config(vec![flaky.url.clone(), good.url.clone()])).unwrap();
    let (files, endpoint) = client.list_files("a/b", "main").await.unwrap();
    assert_eq!(endpoint, good.url);
    assert_eq!(files.len(), 1);
    assert_eq!(*hits.lock().unwrap(), 2, "retries = 1 means two tries on the failing endpoint");
}

#[tokio::test]
async fn a_404_moves_on_at_once_and_all_404s_mean_not_found() {
    let mirror_lags = Fake::start(|_| Response::status(404)).await;
    let good = Fake::start(|_| Response::json(serde_json::json!([]))).await;
    let client = HfClient::new(config(vec![mirror_lags.url.clone(), good.url.clone()])).unwrap();
    client.list_files("a/b", "main").await.unwrap();
    assert_eq!(mirror_lags.requests().len(), 1, "404 is not retried");

    let none = Fake::start(|_| Response::status(404)).await;
    let none2 = Fake::start(|_| Response::status(404)).await;
    let client = HfClient::new(config(vec![none.url.clone(), none2.url.clone()])).unwrap();
    let e = client.list_files("a/b", "main").await.unwrap_err();
    assert!(matches!(e, HubError::NotFound { .. }), "{e:?}");
}

#[tokio::test]
async fn gated_repo_reports_auth_required() {
    let fake = Fake::start(|_| Response::status(401)).await;
    let client = HfClient::new(config(vec![fake.url.clone()])).unwrap();
    let e = client.list_files("a/b", "main").await.unwrap_err();
    assert!(matches!(e, HubError::AuthRequired { .. }), "{e:?}");
}

#[tokio::test]
async fn a_custom_source_gets_no_token_and_the_token_never_shows_in_errors() {
    let secret = "hf_TOPSECRETTOKEN123";
    let fake = Fake::start(|_| Response::status(500)).await;

    // a custom source (here a local server) is not the official origin: no Authorization header at all
    let mut cfg = config(vec![fake.url.clone()]);
    cfg.token = Some(Secret::new(secret));
    cfg.retries = 0;
    let client = HfClient::new(cfg).unwrap();
    let e = client.list_files("a/b", "main").await.unwrap_err();
    assert!(!fake.requests().is_empty());
    assert!(fake.requests().iter().all(|r| r.authorization.is_none()));
    assert!(!format!("{e}").contains(secret));
    assert!(!format!("{e:?}").contains(secret));
    assert!(!format!("{client:?}").contains(secret));

    // a server listed as a token origin (what the official address is in production) gets it, and it is still never printed
    let mut cfg = config(vec![fake.url.clone()]);
    cfg.token = Some(Secret::new(secret));
    cfg.token_origins = vec![fake.url.clone()];
    cfg.retries = 0;
    let client = HfClient::new(cfg).unwrap();
    let e = client.list_files("a/b", "main").await.unwrap_err();
    let reqs = fake.requests();
    assert_eq!(reqs.last().unwrap().authorization.as_deref(), Some(format!("Bearer {secret}").as_str()));
    assert!(!format!("{e}").contains(secret));
    assert!(!format!("{e:?}").contains(secret));
    assert!(!format!("{:?}", client.config()).contains(secret));
}

#[tokio::test]
async fn the_default_source_list_sends_the_token_to_the_official_https_origin_only() {
    let secret = "hf_FAKE_default_source";
    let cfg = HubConfig { token: Some(Secret::new(secret)), ..HubConfig::default() };
    assert_eq!(cfg.token_origins, vec!["https://huggingface.co".to_string()]);
    assert_eq!(cfg.endpoints, vec!["https://hf-mirror.com".to_string(), "https://huggingface.co".to_string()]);
    // the mirror is tried first and must not see the token; only the second default endpoint may
    let c = HfClient::new(cfg).unwrap();
    assert!(!c.sends_token_to("https://hf-mirror.com/api/models/a/b"));
    assert!(c.sends_token_to("https://huggingface.co/api/models/a/b"));
    assert!(!c.sends_token_to("http://huggingface.co/api/models/a/b"), "plain http to the official host");
    assert!(!c.sends_token_to("https://cdn-lfs.huggingface.co/x"), "a sub-domain");
}

#[tokio::test]
async fn a_cross_origin_redirect_does_not_carry_the_token() {
    let secret = "hf_FAKE_redirect";
    let other = Fake::start(|_| Response::json(serde_json::json!([]))).await;
    let other_url = other.url.clone();
    let trusted = Fake::start(move |r| {
        if r.path.starts_with("/api/models/a/b/tree/") {
            Response { status: 302, headers: vec![("location".into(), format!("{other_url}/cdn/tree"))], body: vec![] }
        } else {
            Response::status(404)
        }
    })
    .await;
    let mut cfg = config(vec![trusted.url.clone()]);
    cfg.token = Some(Secret::new(secret));
    cfg.token_origins = vec![trusted.url.clone()];
    let client = HfClient::new(cfg).unwrap();
    let (files, _) = client.list_files("a/b", "main").await.unwrap();
    assert!(files.is_empty());
    assert_eq!(trusted.requests().len(), 1);
    assert_eq!(trusted.requests()[0].authorization.as_deref(), Some(format!("Bearer {secret}").as_str()), "the first hop is a token origin");
    assert_eq!(other.requests().len(), 1, "the redirect was followed");
    assert!(other.requests()[0].authorization.is_none(), "the redirect target is another origin and gets no token");
}

#[tokio::test]
async fn a_same_origin_redirect_keeps_the_token_and_a_redirect_loop_stops() {
    let secret = "hf_FAKE_same_origin";
    let fake = Fake::start(|r| {
        if r.path.starts_with("/api/models/a/b/tree/") {
            Response { status: 302, headers: vec![("location".into(), "/moved/tree".into())], body: vec![] }
        } else if r.path == "/moved/tree" {
            Response::json(serde_json::json!([]))
        } else {
            Response::status(404)
        }
    })
    .await;
    let mut cfg = config(vec![fake.url.clone()]);
    cfg.token = Some(Secret::new(secret));
    cfg.token_origins = vec![fake.url.clone()];
    let client = HfClient::new(cfg).unwrap();
    client.list_files("a/b", "main").await.unwrap();
    let reqs = fake.requests();
    assert_eq!(reqs.len(), 2);
    assert!(reqs.iter().all(|r| r.authorization.as_deref() == Some(format!("Bearer {secret}").as_str())));

    let looping = Fake::start(|_| Response { status: 302, headers: vec![("location".into(), "/again".into())], body: vec![] }).await;
    let mut cfg = config(vec![looping.url.clone()]);
    cfg.retries = 0;
    let e = HfClient::new(cfg).unwrap().list_files("a/b", "main").await.unwrap_err();
    assert!(matches!(e, HubError::Unreachable { .. }), "{e:?}");
    assert!(looping.requests().len() <= 12);
}

/// Issue #76: hf-mirror.com answers some paths with a 308 to huggingface.co. When the final answer is
/// a failure, the recorded attempt names the final URL (after the redirect), not only the endpoint the
/// request started from, so a failed download shows where it ended up.
#[tokio::test]
async fn a_308_to_the_final_url_is_named_in_the_failure() {
    let origin = Fake::start(|_| Response::status(404)).await;
    let origin_url = origin.url.clone();
    let target_url = origin_url.clone();
    let mirror = Fake::start(move |r| {
        if r.path.starts_with("/api/models/a/b/tree/") {
            Response { status: 308, headers: vec![("location".into(), format!("{target_url}/api/models/a/b/tree/main"))], body: vec![] }
        } else {
            Response::status(404)
        }
    })
    .await;
    let mut cfg = config(vec![mirror.url.clone()]);
    cfg.retries = 0;
    let e = HfClient::new(cfg).unwrap().list_files("a/b", "main").await.unwrap_err();
    let text = format!("{e}");
    assert!(matches!(e, HubError::NotFound { .. }) || matches!(e, HubError::Unreachable { .. }), "{e:?}");
    assert!(text.contains(&origin_url) || format!("{e:?}").contains(&origin_url), "the failure names the final URL {origin_url}: {text} / {e:?}");
    assert!(origin.requests().len() == 1, "the 308 was followed once");
}

#[tokio::test]
async fn tree_listing_follows_link_pagination() {
    let fake = Fake::start(|r| {
        if r.path.contains("cursor=page2") {
            Response::json(serde_json::json!([tree_entry("b.gguf", 2)]))
        } else if r.path.starts_with("/api/models/a/b/tree/") {
            let mut resp = Response::json(serde_json::json!([tree_entry("a.gguf", 1)]));
            resp.headers.push(("link".into(), "<https://huggingface.co/api/models/a/b/tree/main?recursive=true&cursor=page2>; rel=\"next\"".into()));
            resp
        } else {
            Response::status(404)
        }
    })
    .await;
    let client = HfClient::new(config(vec![fake.url.clone()])).unwrap();
    let (files, _) = client.list_files("a/b", "main").await.unwrap();
    let names: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(names, vec!["a.gguf", "b.gguf"]);
}

#[tokio::test]
async fn safetensors_header_is_read_in_one_or_two_ranges() {
    // 8-byte length prefix + JSON header, then fake tensor data
    let mut header = serde_json::json!({
        "__metadata__": {"format": "pt"},
        "model.embed_tokens.weight": {"dtype": "BF16", "shape": [1000, 64], "data_offsets": [0, 128000]},
        "model.layers.0.mlp.up_proj.weight": {"dtype": "BF16", "shape": [128, 64], "data_offsets": [128000, 144384]},
    });
    // pad the header so it is larger than the first 64 KiB window
    header["__metadata__"]["pad"] = serde_json::Value::String("x".repeat(70_000));
    let h = header.to_string().into_bytes();
    let mut file = (h.len() as u64).to_le_bytes().to_vec();
    file.extend_from_slice(&h);
    file.extend(std::iter::repeat(0u8).take(144_384));
    let f = file.clone();
    let fake = Fake::start(move |r| serve_file(&f, r, true)).await;
    let client = HfClient::new(config(vec![fake.url.clone()])).unwrap();
    let r = read_safetensors_header(&dyn_client(&client), "a/b", "main", "model.safetensors").await.unwrap();
    assert_eq!(fake.requests().len(), 2, "64 KiB first, then the exact rest");
    assert_eq!(r.bytes_received as usize, 8 + h.len());
    assert_eq!(client.usage().bytes_read as usize, 8 + h.len());
}

#[tokio::test]
async fn a_generic_adapter_does_not_hide_missing_model_shards() {
    let data = GgufBuilder::new()
        .kv("general.architecture", V::Str("llama".into()))
        .kv("general.type", V::Str("adapter".into()))
        .tensor("blk.0.attn_q.weight.lora_a", &[256, 8], 0)
        .build(1 << 20);
    let fake = Fake::start(move |r| {
        if r.path.starts_with("/api/models/test/tiny/tree/") {
            Response::json(serde_json::json!([
                tree_entry("generic.gguf", data.len()),
                tree_entry("m-Q8_0-00001-of-00002.gguf", 1 << 20),
            ]))
        } else if r.path.starts_with("/test/tiny/resolve/main/generic.gguf") {
            serve_file(&data, r, true)
        } else {
            Response::status(404)
        }
    }).await;
    let client = HfClient::new(config(vec![fake.url.clone()])).unwrap();
    let rep = plinth_hub::probe(&client, "test/tiny", "main", &ProbeOptions::new(hw())).await.unwrap();
    assert!(rep.recommended_variant.is_none());
    assert_eq!(rep.variants.len(), 1);
    assert!(!rep.variants[0].complete);
    assert_eq!(rep.variants[0].shards, 2);
    assert!(rep.notes.iter().any(|n| n.contains("LoRA adapter")));
}

#[tokio::test]
async fn probe_runs_end_to_end_against_the_fake_hub() {
    let data = llama_gguf(40_000);
    let size = data.len();
    let d = data.clone();
    let fake = Fake::start(move |r| {
        let p = r.path.as_str();
        if p.starts_with("/api/models/test/tiny/tree/") {
            Response::json(serde_json::json!([
                tree_entry("tiny-Q4_0.gguf", size),
                {"type":"file","path":"README.md","size":100,"oid":"x"},
            ]))
        } else if p == "/api/models/test/tiny" {
            Response::json(serde_json::json!({"id":"test/tiny","downloads":1234,"likes":5,"sha":"deadbeef","tags":["gguf","base_model:quantized:test/tiny-base"],"pipeline_tag":"text-generation"}))
        } else if p.starts_with("/test/tiny/resolve/main/tiny-Q4_0.gguf") {
            serve_file(&d, r, true)
        } else {
            Response::status(404)
        }
    })
    .await;
    let client = HfClient::new(config(vec![fake.url.clone()])).unwrap();
    let rep = plinth_hub::probe(&client, "test/tiny", "main", &ProbeOptions::new(hw())).await.unwrap();
    let json = serde_json::to_value(&rep).unwrap();
    assert_eq!(json["kind"], "gguf");
    assert_eq!(json["label"], "estimate");
    assert_eq!(json["model"]["architecture"], "llama");
    assert_eq!(json["info"]["downloads"], 1234);
    assert_eq!(rep.variants.len(), 1);
    assert_eq!(rep.recommended_variant.as_deref(), Some(rep.variants[0].id.as_str()));
    let llama = rep.compat.iter().find(|c| format!("{:?}", c.engine) == "LlamaCpp").unwrap();
    assert!(matches!(llama.verdict, plinth_hub::compat::Verdict::Runnable), "{:?}", llama.verdict);
    // Header bytes only: 2 MiB window at most, and the usage in the report is the client's own count.
    assert!(rep.usage.bytes_read <= (2 << 20) + 64 * 1024, "{:?}", rep.usage);
    assert!(rep.usage.bytes_read < (size as u64), "must not read the whole file");
    assert_eq!(rep.usage.bytes_read, client.usage().bytes_read);
}

#[tokio::test]
async fn quick_probe_reads_tens_of_kilobytes_and_agrees_with_the_full_probe() {
    use plinth_hub::probe::ReadDepth;
    let data = llama_gguf(40_000);
    let size = data.len();
    let d = data.clone();
    let fake = Fake::start(move |r| {
        let p = r.path.as_str();
        if p.starts_with("/api/models/test/tiny/tree/") {
            Response::json(serde_json::json!([tree_entry("tiny-Q4_0.gguf", size)]))
        } else if p == "/api/models/test/tiny" {
            Response::json(serde_json::json!({"id":"test/tiny","downloads":1,"likes":1,"sha":"deadbeef","tags":["gguf"],"pipeline_tag":"text-generation"}))
        } else if p.starts_with("/test/tiny/resolve/main/tiny-Q4_0.gguf") {
            serve_file(&d, r, true)
        } else {
            Response::status(404)
        }
    })
    .await;
    let client = HfClient::new(config(vec![fake.url.clone()])).unwrap();
    let full = plinth_hub::probe(&client, "test/tiny", "main", &ProbeOptions::new(hw())).await.unwrap();
    let mut o = ProbeOptions::new(hw());
    o.depth = ReadDepth::Quick;
    let quick = plinth_hub::probe(&client, "test/tiny", "main", &o).await.unwrap();
    assert!(full.usage.bytes_read >= 1 << 20);
    assert!(quick.usage.bytes_read < 64 * 1024, "{:?}", quick.usage);
    assert!(quick.usage.bytes_read * 20 < full.usage.bytes_read);
    let (qm, fm) = (quick.model.as_ref().unwrap(), full.model.as_ref().unwrap());
    assert_eq!((qm.layers, qm.embedding_length, qm.context_length, qm.vocab_size), (fm.layers, fm.embedding_length, fm.context_length, fm.vocab_size));
    assert_eq!(quick.variants.len(), 1);
    assert_eq!(quick.variants[0].id, full.variants[0].id);
    assert!(quick.model.as_ref().unwrap().has_chat_template.is_none(), "behind the tokenizer: unknown in a quick read");
}
#[tokio::test]
async fn probe_of_a_missing_repo_is_not_found() {
    let fake = Fake::start(|_| Response::status(404)).await;
    let client = HfClient::new(config(vec![fake.url.clone()])).unwrap();
    let e = plinth_hub::probe(&client, "no/such", "main", &ProbeOptions::new(hw())).await.unwrap_err();
    assert!(matches!(e, HubError::NotFound { .. }), "{e:?}");
}

/// Real network. `cargo test -p plinth-hub --test http -- --ignored` (reads a few MiB).
#[tokio::test]
#[ignore]
async fn live_probe_of_a_small_repo() {
    let client = HfClient::new(HubConfig::default()).unwrap();
    let rep = plinth_hub::probe(&client, "unsloth/gemma-3-270m-it-GGUF", "main", &ProbeOptions::new(hw())).await.unwrap();
    assert_eq!(rep.model.as_ref().unwrap().architecture, "gemma3");
    assert!(rep.usage.bytes_read < 32 << 20);
}

// ---------------------------------------------------------------- ModelScope fixtures

fn ms_config(endpoints: Vec<String>) -> plinth_hub::MsConfig {
    std::env::set_var("NO_PROXY", "127.0.0.1,localhost");
    std::env::set_var("no_proxy", "127.0.0.1,localhost");
    plinth_hub::MsConfig {
        endpoints,
        retries: 1,
        retry_backoff: Duration::from_millis(5),
        connect_timeout: Duration::from_secs(2),
        request_timeout: Duration::from_secs(10),
        ..plinth_hub::MsConfig::default()
    }
}

fn ms_file(path: &str, size: usize, sha: &str) -> serde_json::Value {
    serde_json::json!({"Path":path,"Type":"blob","Size":size,"Sha256":sha})
}

/// The shapes modelscope.cn answers with, served from a local fake endpoint.
async fn modelscope_repo(bytes: &[u8]) -> Fake {
    let gguf = bytes.to_vec();
    let search = serde_json::json!({"success":true,"data":{"models":[
        {"id":"test/tiny-GGUF","downloads":12,"likes":3,"tasks":["text-generation"],
         "tags":["library:gguf","custom_tag:gguf"],"private":false,"gated":false}
    ],"total_count":1}});
    let branches = serde_json::json!({"Code":200,"Success":true,"Data":{"RevisionMap":{
        "Branches":[{"Revision":"master","Sha":"0123456789abcdef0123456789abcdef01234567"}],"Tags":[]}}});
    let digest = format!("{:064x}", 1);
    let files = serde_json::json!({"Code":200,"Success":true,"Data":{"Files":[
        ms_file("m-Q4_K_M.gguf", gguf.len(), &digest),
        ms_file("mmproj-F16.gguf", 50, &format!("{:064x}", 2)),
        ms_file("MTP/mtp-m-Q8_0.gguf", 40, &format!("{:064x}", 3)),
        ms_file("twin.strata", 30, &format!("{:064x}", 4)),
        ms_file("twin-ple-q4.gguf", 20, &format!("{:064x}", 5)),
        ms_file("config.json", 2, &format!("{:064x}", 6))
    ]}});
    let detail = serde_json::json!({"success":true,"data":{"id":"test/tiny-GGUF","downloads":12,"likes":3,
        "tasks":["text-generation"],"tags":["library:gguf","custom_tag:qwen"],"private":false,"gated":false}});
    let d = gguf.clone();
    Fake::start(move |r| {
        let p = r.path.split('?').next().unwrap_or("");
        if p == "/openapi/v1/models" {
            return Response::json(search.clone());
        }
        if p == "/openapi/v1/models/test/tiny-GGUF" {
            return Response::json(detail.clone());
        }
        if p == "/api/v1/models/test/tiny-GGUF/revisions" {
            return Response::json(branches.clone());
        }
        if p == "/api/v1/models/test/tiny-GGUF/repo/files" {
            return Response::json(files.clone());
        }
        if p.starts_with("/models/test/tiny-GGUF/resolve/") && p.ends_with("/m-Q4_K_M.gguf") {
            return serve_file(&d, r, true);
        }
        if p.starts_with("/models/test/tiny-GGUF/resolve/") && p.ends_with("/config.json") {
            return Response { status: 200, headers: vec![], body: b"{}".to_vec() };
        }
        Response::status(404)
    })
    .await
}

#[tokio::test]
async fn modelscope_search_reaches_the_utf8_query_and_returns_the_hf_hit_shape() {
    let fake = modelscope_repo(&llama_gguf(10)).await;
    let client = MsClient::new(ms_config(vec![fake.url.clone()])).unwrap();
    let page = client.search_page("千问 GGUF", 5, "downloads").await.unwrap();
    assert_eq!(page.total_count, 1);
    assert_eq!(page.models.len(), 1);
    let h = &page.models[0];
    assert_eq!(h.id, "test/tiny-GGUF");
    assert!(h.is_gguf);
    assert_eq!(h.library_name.as_deref(), Some("gguf"));
    assert_eq!(h.downloads, 12);
    // The query went out as UTF-8 percent-encoding, not as a lossy ASCII stand-in.
    let req = fake.requests().into_iter().find(|r| r.path.starts_with("/openapi/v1/models?")).unwrap();
    assert!(req.path.contains("search=%E5%8D%83%E9%97%AE+GGUF"), "{}", req.path);
    assert!(req.path.contains("filter.library=gguf"), "{}", req.path);
}

#[tokio::test]
async fn a_modelscope_probe_reads_the_same_report_from_a_modelscope_layout() {
    let data = llama_gguf(40_000);
    let fake = modelscope_repo(&data).await;
    let client: Arc<dyn RepoApi> = Arc::new(MsClient::new(ms_config(vec![fake.url.clone()])).unwrap());
    let mut opts = ProbeOptions::new(hw());
    opts.ple_files = vec!["twin-ple-q4.gguf".into()];
    let rep = plinth_hub::probe::probe_pinned_with(&client, "test/tiny-GGUF", "main", &opts).await.unwrap();
    assert_eq!(rep.source, plinth_hub::RepoSource::ModelScope);
    assert_eq!(rep.repo, "test/tiny-GGUF");
    assert_eq!(rep.revision, "0123456789abcdef0123456789abcdef01234567", "the commit the branch resolved to");
    assert_eq!(rep.resolved_sha.as_deref(), Some("0123456789abcdef0123456789abcdef01234567"));
    assert_eq!(rep.info.downloads, Some(12));
    let model = rep.model.as_ref().unwrap();
    assert_eq!(model.architecture, "llama");
    assert!(model.multimodal_projector, "mmproj is discovered in a ModelScope layout");
    assert_eq!(rep.mmproj.len(), 1);
    assert_eq!(rep.mmproj[0].files[0].path, "mmproj-F16.gguf");
    assert!(rep.other_gguf.iter().any(|g| g.id == "MTP/mtp-m-Q8_0" && g.kind == plinth_hub::repo::GgufKind::Draft), "MTP head");
    assert!(rep.other_gguf.iter().any(|g| g.id == "twin-ple-q4" && g.kind == plinth_hub::repo::GgufKind::Ple), "PLE table beside the Stratia pack");
    assert_eq!(rep.variants.len(), 1);
    assert!(rep.variants[0].complete);
    assert!(rep.variants[0].plan.is_some());
    assert_eq!(rep.recommended_variant.as_deref(), Some("m-Q4_K_M"));
}

#[tokio::test]
async fn a_deleted_modelscope_file_list_is_not_found_while_malformed_answers_stay_retryable() {
    let fake = Fake::start(|r| {
        let p = r.path.split('?').next().unwrap_or("");
        if p == "/api/v1/models/gone/repo/repo/files" {
            Response::json(serde_json::json!({"Code":404,"Success":false,"Message":"repository not found","Data":null}))
        } else if p == "/api/v1/models/broken/repo/repo/files" {
            Response::json(serde_json::json!({"Code":500,"Success":false,"Message":"temporary failure","Data":null}))
        } else if p == "/api/v1/models/garbled/repo/repo/files" {
            Response { status: 200, headers: vec![], body: b"not json".to_vec() }
        } else {
            Response::status(404)
        }
    })
    .await;
    let client = MsClient::new(ms_config(vec![fake.url.clone()])).unwrap();
    let gone = client.files("gone/repo", "main").await.unwrap_err();
    assert!(matches!(gone, HubError::NotFound { .. }), "Code 404 must end the hit as missing: {gone:?}");
    let broken = client.files("broken/repo", "main").await.unwrap_err();
    assert!(matches!(broken, HubError::BadResponse { .. }), "a non-404 failed envelope stays retryable: {broken:?}");
    let garbled = client.files("garbled/repo", "main").await.unwrap_err();
    assert!(matches!(garbled, HubError::BadResponse { .. }), "malformed bodies stay retryable: {garbled:?}");
}

#[tokio::test]
async fn a_modelscope_file_envelope_404_falls_back_to_the_next_endpoint() {
    let digest = format!("{:064x}", 7);
    let stale = Fake::start(|_| {
        Response::json(serde_json::json!({"Code":404,"Success":false,"Message":"repository not found","Data":null}))
    })
    .await;
    let d = digest.clone();
    let good = Fake::start(move |r| {
        let p = r.path.split('?').next().unwrap_or("");
        if p == "/api/v1/models/team/model/repo/files" {
            Response::json(serde_json::json!({"Code":200,"Success":true,"Data":{"Files":[
                ms_file("model-Q4_0.gguf", 10, &d)
            ]}}))
        } else {
            Response::status(404)
        }
    })
    .await;
    let client = MsClient::new(ms_config(vec![stale.url.clone(), good.url.clone()])).unwrap();
    let (files, endpoint) = client.files("team/model", "main").await.unwrap();
    assert_eq!(endpoint, good.url, "an HTTP 200 envelope 404 from a stale mirror falls through");
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path, "model-Q4_0.gguf");
    assert_eq!(files[0].sha256.as_deref(), Some(digest.as_str()));
    assert_eq!(stale.requests().len(), 1, "the stale mirror is asked once, then the next endpoint answers");

    let missing = Fake::start(|_| {
        Response::json(serde_json::json!({"Code":404,"Success":false,"Message":"repository not found","Data":null}))
    })
    .await;
    let missing_http = Fake::start(|_| Response::status(404)).await;
    let client = MsClient::new(ms_config(vec![missing.url.clone(), missing_http.url.clone()])).unwrap();
    let e = client.files("team/model", "main").await.unwrap_err();
    assert!(matches!(e, HubError::NotFound { .. }), "all mirrors missing the repository is still NotFound: {e:?}");
}

#[tokio::test]
async fn a_modelscope_only_plan_uses_modelscope_identity_and_never_needs_hugging_face() {
    let data = llama_gguf(100);
    let fake = modelscope_repo(&data).await;
    let ms = MsClient::new(ms_config(vec![fake.url.clone()])).unwrap();
    let (files, endpoint) = ms.list_files("test/tiny-GGUF", "main").await.unwrap();
    let authority = plinth_hub::plan::SourceListing::new(plinth_hub::RepoSource::ModelScope, endpoint, files);
    let order = [(plinth_hub::RepoSource::ModelScope, fake.url.clone())];
    let origins = plinth_hub::plan::assign_file_sources(&authority, &[], &order);
    assert_eq!(origins.len(), 6);
    for o in &origins {
        assert_eq!(o.source, plinth_hub::RepoSource::ModelScope);
        assert_eq!(o.identity, plinth_hub::RepoSource::ModelScope);
        assert!(o.sha256.is_some(), "ModelScope publishes a digest for every file");
        assert!(o.fallbacks.is_empty());
    }
}

#[tokio::test]
async fn a_modelscope_transient_failed_envelope_also_falls_back_to_the_next_endpoint() {
    let digest = format!("{:064x}", 7);
    let d = digest.clone();
    let good = Fake::start(move |r| {
        let p = r.path.split('?').next().unwrap_or("");
        if p == "/api/v1/models/team/model/repo/files" {
            Response::json(serde_json::json!({"Code":200,"Success":true,"Data":{"Files":[
                ms_file("model-Q4_0.gguf", 10, &d)
            ]}}))
        } else {
            Response::status(404)
        }
    })
    .await;

    // A mirror answering HTTP 200 with a retryable failure envelope is retried once on that
    // mirror and then falls through to the next endpoint, just like an HTTP 5xx answer.
    let broken = Fake::start(|_| {
        Response::json(serde_json::json!({"Code":500,"Success":false,"Message":"temporary failure","Data":null}))
    })
    .await;
    let client = MsClient::new(ms_config(vec![broken.url.clone(), good.url.clone()])).unwrap();
    let (files, endpoint) = client.files("team/model", "main").await.unwrap();
    assert_eq!(endpoint, good.url, "a failed file-list envelope from one mirror must not hide the next");
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path, "model-Q4_0.gguf");
    assert_eq!(files[0].sha256.as_deref(), Some(digest.as_str()));
    assert_eq!(broken.requests().len(), 2, "the failed envelope is retried once on the same endpoint");
    assert_eq!(good.requests().len(), 1);

    // A malformed HTTP 200 body from one mirror is also retried and falls through to the next.
    let garbled = Fake::start(|_| Response { status: 200, headers: vec![], body: b"<html>bad gateway</html>".to_vec() }).await;
    let client = MsClient::new(ms_config(vec![garbled.url.clone(), good.url.clone()])).unwrap();
    let (files, endpoint) = client.files("team/model", "main").await.unwrap();
    assert_eq!(endpoint, good.url, "a malformed file-list body from one mirror must not hide the next");
    assert_eq!(files.len(), 1);
    assert_eq!(garbled.requests().len(), 2, "the malformed body is retried once on the same endpoint");

    // A missing mirror next to a transient failure stays retryable, never NotFound.
    let missing = Fake::start(|_| {
        Response::json(serde_json::json!({"Code":404,"Success":false,"Message":"repository not found","Data":null}))
    })
    .await;
    let client = MsClient::new(ms_config(vec![missing.url.clone(), broken.url.clone()])).unwrap();
    let e = client.files("team/model", "main").await.unwrap_err();
    assert!(matches!(e, HubError::BadResponse { .. }), "missing plus transient is retryable, not NotFound: {e:?}");
    assert_eq!(missing.requests().len(), 1, "envelope 404 is not retried");
}

#[tokio::test]
async fn a_modelscope_failed_envelope_message_resembling_404_does_not_count_as_missing() {
    // A transient Code 500 envelope may carry free-form provider text that happens to end in the
    // client's missing diagnostics ("HTTP 404" / "file list Code 404"). Next to a real 404 mirror
    // the result is still mixed missing/transient and must stay retryable, never NotFound.
    for message in ["Upstream returned HTTP 404", "file list Code 404"] {
        let missing = Fake::start(|_| Response::status(404)).await;
        let failed = Fake::start(move |_| {
            Response::json(serde_json::json!({"Code":500,"Success":false,"Message":message,"Data":null}))
        })
        .await;
        for endpoints in [vec![missing.url.clone(), failed.url.clone()], vec![failed.url.clone(), missing.url.clone()]] {
            let client = MsClient::new(ms_config(endpoints)).unwrap();
            let e = client.files("team/model", "main").await.unwrap_err();
            assert!(matches!(e, HubError::BadResponse { .. }), "a transient envelope mentioning {message:?} stays retryable, not NotFound: {e:?}");
        }
        assert_eq!(missing.requests().len(), 2, "the real 404 mirror is asked once in each ordering");
        assert_eq!(failed.requests().len(), 4, "the failed envelope is retried once per lookup in each ordering");
    }
}

#[tokio::test]
async fn cli_search_filters_non_gguf_hits_before_applying_the_requested_limit() {
    let fake = Fake::start(|r| {
        if r.path.starts_with("/api/models?") {
            assert!(r.path.contains("filter=gguf"), "{}", r.path);
            assert!(!r.path.contains("filter=ninfer"), "the CLI search stays GGUF-only: {}", r.path);
            let item = |id: &str, tags: &[&str]| serde_json::json!({ "id": id, "tags": tags, "library_name": "gguf" });
            // Enough GGUF hits to fill a limit of three, preceded by NInfer-only hits a
            // registry might return in a mixed response despite the filter.
            Response::json(serde_json::json!([
                { "id": "org/ninfer-first", "tags": ["ninfer"], "library_name": "ninfer" },
                { "id": "org/ninfer-second", "tags": ["ninfer"], "library_name": "ninfer" },
                item("org/one-GGUF", &["gguf"]),
                item("org/two-GGUF", &["gguf"]),
                item("org/three-GGUF", &["gguf"]),
                item("org/four-GGUF", &["gguf"])
            ]))
        } else {
            Response::status(404)
        }
    })
    .await;
    let client = HfClient::new(config(vec![fake.url.clone()])).unwrap();
    let hits = client.search("qwen", 3).await.unwrap();
    let ids: Vec<&str> = hits.iter().map(|h| h.id.as_str()).collect();
    assert_eq!(ids, vec!["org/one-GGUF", "org/two-GGUF", "org/three-GGUF"]);
    assert!(hits.iter().all(|h| h.is_gguf));
    assert_eq!(fake.requests().len(), 1, "the CLI search asks only the GGUF endpoint");
}
