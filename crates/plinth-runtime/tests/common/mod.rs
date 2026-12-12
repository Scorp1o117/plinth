//! A tiny HTTP/1.1 file server with fault injection, for downloader tests. Loopback only.

#![allow(dead_code)]

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

#[derive(Clone, Default)]
pub struct Mode {
    /// Answer every request with this status and no body.
    pub status: Option<u16>,
    /// Answer ModelScope API requests (`/api/v1/models/…`) with this status: a listing that 404s or
    /// 500s, while the file transfer itself still works. `None` is the good listing below.
    pub ms_api_status: Option<u16>,
    /// Serve at most this many body bytes in total, then cut the connection and answer 503.
    pub budget: Option<usize>,
    /// Pause between 64 KiB pieces of a body.
    pub throttle: Option<Duration>,
    /// Ignore `Range` and always answer 200 with the whole file.
    pub ignore_range: bool,
    /// Override just the last byte in Content-Range, leaving the body untouched.
    pub range_end: Option<usize>,
    /// Limit each 206 to this many bytes, with matching headers.
    pub range_limit: Option<usize>,
    /// Delimit a response by closing the connection.
    pub omit_length: bool,
}

#[derive(Default)]
pub struct State {
    pub files: Mutex<HashMap<String, Vec<u8>>>,
    /// ModelScope listings: `repo` -> files a `repo/files` answer carries (path, bytes).
    pub ms_files: Mutex<HashMap<String, Vec<(String, Vec<u8>)>>>,
    pub mode: Mutex<Mode>,
    /// (path, Range header) of every request.
    pub log: Mutex<Vec<(String, Option<String>)>>,
    /// (path, Authorization header) of every request.
    pub auth_log: Mutex<Vec<(String, Option<String>)>>,
    /// Requests for these paths are answered with a 302 to the given absolute URL.
    pub redirects: Mutex<HashMap<String, String>>,
    pub metadata: Mutex<HashMap<String, serde_json::Value>>,
    pub served_bytes: AtomicUsize,
    active_conns: AtomicUsize,
    pub max_conns: AtomicUsize,
    active_paths: Mutex<HashMap<String, usize>>,
    pub max_distinct_paths: AtomicUsize,
}

pub struct TestServer {
    pub url: String,
    pub state: Arc<State>,
}

impl TestServer {
    pub async fn start() -> TestServer {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let state = Arc::new(State::default());
        let st = state.clone();
        tokio::spawn(async move {
            loop {
                let Ok((sock, _)) = listener.accept().await else { return };
                tokio::spawn(handle(sock, st.clone()));
            }
        });
        TestServer { url, state }
    }

    /// Serve `data` at `/{repo}/resolve/main/{file}`.
    pub fn put(&self, repo: &str, file: &str, data: Vec<u8>) {
        self.state.files.lock().unwrap().insert(format!("/{repo}/resolve/main/{file}"), data);
    }

    /// Serve `data` at the ModelScope address `/{base}/models/{repo}/resolve/main/{file}` — the
    /// shape the ModelScope tests download through (the same bytes a Hugging Face `put` serves at
    /// its own address, on a second server).
    pub fn put_ms(&self, repo: &str, file: &str, data: Vec<u8>) {
        self.state.files.lock().unwrap().insert(format!("/models/{repo}/resolve/main/{file}"), data);
    }

    /// One ModelScope `repo/files` listing entry: the file's path and the bytes it pretends to be.
    /// The listing's digest is the bytes' real SHA-256 unless a test wants a lying one.
    pub fn ms_put(&self, repo: &str, file: &str, data: Vec<u8>) {
        self.state.ms_files.lock().unwrap().entry(repo.to_string()).or_default().push((file.to_string(), data));
    }

    pub fn set_mode(&self, f: impl FnOnce(&mut Mode)) {
        f(&mut self.state.mode.lock().unwrap());
    }

    /// Authorization headers seen so far (None = the request had none).
    pub fn auth_headers(&self) -> Vec<Option<String>> {
        self.state.auth_log.lock().unwrap().iter().map(|(_, a)| a.clone()).collect()
    }

    pub fn redirect(&self, path: &str, to: &str) {
        self.state.redirects.lock().unwrap().insert(path.to_string(), to.to_string());
    }

    pub fn requests(&self) -> usize {
        self.state.log.lock().unwrap().len()
    }

    pub fn served(&self) -> usize {
        self.state.served_bytes.load(Ordering::SeqCst)
    }

    /// Range start offsets seen so far.
    pub fn range_starts(&self) -> Vec<u64> {
        self.state
            .log
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(_, r)| r.as_ref()?.strip_prefix("bytes=")?.split('-').next()?.parse().ok())
            .collect()
    }
}

/// Deterministic pseudo-random bytes.
pub fn data(len: usize, seed: u64) -> Vec<u8> {
    let mut x = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 24) as u8
        })
        .collect()
}

pub fn sha256_hex(d: &[u8]) -> String {
    hex::encode(Sha256::digest(d))
}

struct ConnGuard(Arc<State>, String);

impl ConnGuard {
    fn new(st: &Arc<State>, path: &str) -> ConnGuard {
        let n = st.active_conns.fetch_add(1, Ordering::SeqCst) + 1;
        st.max_conns.fetch_max(n, Ordering::SeqCst);
        let mut ap = st.active_paths.lock().unwrap();
        *ap.entry(path.to_string()).or_default() += 1;
        st.max_distinct_paths.fetch_max(ap.len(), Ordering::SeqCst);
        ConnGuard(st.clone(), path.to_string())
    }
}

impl Drop for ConnGuard {
    fn drop(&mut self) {
        self.0.active_conns.fetch_sub(1, Ordering::SeqCst);
        let mut ap = self.0.active_paths.lock().unwrap();
        if let Some(c) = ap.get_mut(&self.1) {
            *c -= 1;
            if *c == 0 {
                ap.remove(&self.1);
            }
        }
    }
}

async fn read_request(sock: &mut TcpStream) -> Option<(String, String, HashMap<String, String>, Vec<u8>)> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let head_end = loop {
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break p;
        }
        let n = sock.read(&mut tmp).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let mut lines = head.lines();
    let mut first = lines.next()?.split_whitespace();
    let method = first.next()?.to_string();
    let path = first.next()?.to_string();
    let headers: HashMap<String, String> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_lowercase(), v.trim().to_string()))
        .collect();
    let want: usize = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
    let mut body = buf[head_end + 4..].to_vec();
    while body.len() < want {
        let n = sock.read(&mut tmp).await.ok()?;
        if n == 0 {
            return None;
        }
        body.extend_from_slice(&tmp[..n]);
    }
    Some((method, path, headers, body))
}

async fn respond(sock: &mut TcpStream, status: u16, headers: &[(&str, String)], body: &[u8]) {
    let reason = match status {
        200 => "OK",
        206 => "Partial Content",
        404 => "Not Found",
        _ => "Error",
    };
    let mut head = format!("HTTP/1.1 {status} {reason}\r\nConnection: close\r\nContent-Length: {}\r\n", body.len());
    for (k, v) in headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    let _ = sock.write_all(head.as_bytes()).await;
    let _ = sock.write_all(body).await;
    let _ = sock.shutdown().await;
}

async fn handle(mut sock: TcpStream, st: Arc<State>) {
    let Some((method, path, headers, body)) = read_request(&mut sock).await else { return };
    let range = headers.get("range").cloned();
    st.log.lock().unwrap().push((path.clone(), range.clone()));
    st.auth_log.lock().unwrap().push((path.clone(), headers.get("authorization").cloned()));
    let mode = st.mode.lock().unwrap().clone();

    if let Some(code) = mode.status {
        return respond(&mut sock, code, &[], b"").await;
    }

    let redirect = st.redirects.lock().unwrap().get(&path).cloned();
    if let Some(to) = redirect {
        return respond(&mut sock, 302, &[("Location", to)], b"").await;
    }

    let metadata = st.metadata.lock().unwrap().get(&path).cloned();
    if let Some(value) = metadata {
        return respond(&mut sock, 200, &[], &serde_json::to_vec(&value).unwrap()).await;
    }

    // ModelScope listing: GET /api/v1/models/{repo}/repo/files?Revision={rev}&Recursive=true
    // The revision is the query string, which the fake server's path keeps (read_request does not
    // split it). `main` must arrive here as `master` — ModelScope's name — because that mapping is
    // part of what the tests prove; a listing asked for as `main` answers like the real service (404).
    if method == "GET" && path.contains("/repo/files") {
        if let Some(code) = mode.ms_api_status {
            let body = serde_json::json!({"Code": code, "Success": false, "Message": "forced API failure"});
            return respond(&mut sock, code, &[], serde_json::to_vec(&body).unwrap().as_slice()).await;
        }
        let no_q = path.split('?').next().unwrap_or("");
        let repo = no_q
            .trim_start_matches("/api/v1/models/")
            .strip_suffix("/repo/files")
            .unwrap_or("")
            .to_string();
        let rev_master = path.contains("Revision=master");
        let entries = st.ms_files.lock().unwrap().get(&repo).cloned();
        let Some(entries) = entries.filter(|_| rev_master) else {
            let body = serde_json::json!({"Code": 10010205001i64, "Success": false, "Message": "record not found"});
            return respond(&mut sock, 404, &[], serde_json::to_vec(&body).unwrap().as_slice()).await;
        };
        let files: Vec<serde_json::Value> = entries
            .iter()
            .map(|(p, d)| serde_json::json!({"Path": p, "Type": "blob", "Size": d.len(), "Sha256": sha256_hex(d), "IsLFS": true}))
            .collect();
        let body = serde_json::json!({"Code": 200, "Success": true, "Message": "success", "Data": {"Files": files}});
        return respond(&mut sock, 200, &[("Content-Type", "application/json".into())], serde_json::to_vec(&body).unwrap().as_slice()).await;
    }

    // paths-info: POST /api/models/{repo}/paths-info/{rev}
    if method == "POST" && path.contains("/paths-info/") {
        let repo = path.trim_start_matches("/api/models/").split("/paths-info/").next().unwrap_or("").to_string();
        let req: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
        let mut out = Vec::new();
        for p in req["paths"].as_array().cloned().unwrap_or_default() {
            let p = p.as_str().unwrap_or("").to_string();
            if let Some(d) = st.files.lock().unwrap().get(&format!("/{repo}/resolve/main/{p}")) {
                out.push(serde_json::json!({"type":"file","path":p,"size":d.len(),"oid":"0123456789abcdef0123456789abcdef01234567",
                    "lfs":{"oid":sha256_hex(d),"size":d.len(),"pointerSize":134}}));
            }
        }
        let b = serde_json::to_vec(&out).unwrap();
        return respond(&mut sock, 200, &[("Content-Type", "application/json".into())], &b).await;
    }

    if method == "HEAD" {
        let file = st.files.lock().unwrap().get(&path).cloned();
        let Some(file) = file else { return respond(&mut sock, 404, &[], b"").await };
        return respond(&mut sock, 200, &[("x-linked-size", file.len().to_string()), ("x-linked-etag", sha256_hex(&file))], b"").await;
    }

    let file = st.files.lock().unwrap().get(&path).cloned();
    let Some(file) = file else { return respond(&mut sock, 404, &[], b"").await };
    let total = file.len();
    if let Some(b) = mode.budget {
        if st.served_bytes.load(Ordering::SeqCst) >= b {
            return respond(&mut sock, 503, &[], b"").await;
        }
    }
    let (status, start, end) = match (&range, mode.ignore_range) {
        (Some(r), false) => {
            let spec = r.trim_start_matches("bytes=");
            let (a, b) = spec.split_once('-').unwrap_or((spec, ""));
            let a: usize = a.parse().unwrap_or(0);
            let b: usize = b.parse().unwrap_or(total.saturating_sub(1));
            if a >= total {
                return respond(&mut sock, 416, &[("Content-Range", format!("bytes */{total}"))], b"").await;
            }
            let last = mode.range_limit.map_or(b, |n| b.min(a + n - 1));
            (206, a, last.min(total - 1))
        }
        _ => (200, 0, total.saturating_sub(1)),
    };
    let body = &file[start..=end];
    let guard = ConnGuard::new(&st, &path);
    let mut head = format!("HTTP/1.1 {status} X\r\nConnection: close\r\n");
    if !mode.omit_length {
        head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    if status == 206 {
        let end = mode.range_end.unwrap_or(end);
        head.push_str(&format!("Content-Range: bytes {start}-{end}/{total}\r\n"));
    }
    head.push_str("\r\n");
    if sock.write_all(head.as_bytes()).await.is_err() {
        return;
    }
    let pieces = body.len().div_ceil(64 * 1024);
    for (i, piece) in body.chunks(64 * 1024).enumerate() {
        let mut piece = piece;
        if let Some(b) = mode.budget {
            let used = st.served_bytes.load(Ordering::SeqCst);
            if used >= b {
                return; // cut the connection mid-body
            }
            let left = b - used;
            if piece.len() > left {
                piece = &piece[..left];
            }
        }
        if sock.write_all(piece).await.is_err() {
            return;
        }
        st.served_bytes.fetch_add(piece.len(), Ordering::SeqCst);
        if let Some(b) = mode.budget {
            if st.served_bytes.load(Ordering::SeqCst) >= b {
                return;
            }
        }
        if i + 1 == pieces {
            // The body is complete: stop counting this connection before the client can start another.
            drop(guard);
            break;
        }
        if let Some(d) = mode.throttle {
            tokio::time::sleep(d).await;
        }
    }
    let _ = sock.shutdown().await;
}

pub fn distinct(v: &[u64]) -> HashSet<u64> {
    v.iter().copied().collect()
}
