//! Download seam. The real work (several URLs in order, resume, SHA-256 check, quarantine of a bad
//! file, free-space check) is done by `plinth-runtime`'s downloader; this module gives the engine
//! adapters a small blocking call on top of it.
//!
//! [`RuntimeDownloader`] owns a tokio runtime. Its `download` blocks the calling thread, so call it
//! from a plain thread or `spawn_blocking`, never from inside an async task.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use plinth_runtime::progress::{FnSink, TaskProgress, TaskState};
use plinth_runtime::{AssetRequest, DownloaderConfig};
use sha2::{Digest, Sha256};

use crate::adapter::{Progress, ProgressEvent};
use crate::error::{Error, IoContext, Result};

/// A client builder with the TLS provider installed. `reqwest` is built without a default
/// provider, so every client in this crate and its callers is made through this.
pub fn http_client_builder() -> reqwest::ClientBuilder {
    plinth_runtime::download::remote::init_tls();
    reqwest::Client::builder()
}

#[derive(Debug, Clone)]
pub struct DownloadRequest {
    /// Complete URLs of the same file, tried in order (mirror first, official source last).
    pub urls: Vec<String>,
    pub dest: PathBuf,
    pub expected_sha256: String,
    pub expected_size: u64,
}

pub trait Downloader: Send + Sync {
    /// Fetches the file to `req.dest`. The file at `dest` exists only if its SHA-256 matched.
    /// Blocking: call it from `spawn_blocking` inside async code. Stops early with
    /// [`Error::Cancelled`] when `sink.cancelled()` turns true; the partial file is kept for a resume.
    fn download(&self, req: &DownloadRequest, sink: &dyn Progress) -> Result<()>;
}

/// SHA-256 of bytes from an already opened reader (used by the component cache precheck with a
/// no-recall handle); read errors keep the path context.
pub(crate) fn sha256_reader(mut reader: impl Read, path: &Path) -> Result<String> {
    #[cfg(test)]
    crate::reparse::testing::note_content_read();
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = reader.read(&mut buf).at(path)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex::encode(h.finalize()))
}

pub fn sha256_file(path: &Path) -> Result<String> {
    let f = File::open(path).at(path)?;
    sha256_reader(f, path)
}

/// The only origin that gets a Hugging Face token: Hugging Face's own HTTPS address on its default port.
/// A mirror, any other URL and a redirect to another origin get no credentials.
pub const CREDENTIAL_ORIGIN: &str = plinth_core::origin::OFFICIAL_ORIGIN;

/// True when `url` is on [`CREDENTIAL_ORIGIN`] or on `extra` (tests add a local server there).
pub fn gets_credentials(url: &str, extra: &[String]) -> bool {
    let Ok(u) = reqwest::Url::parse(url) else { return false };
    // the same rule as the hub client and the runtime downloader
    plinth_core::origin::TokenOrigins::with_extra(extra).allows(
        u.scheme(),
        u.host_str().unwrap_or(""),
        u.port_or_known_default(),
        !u.username().is_empty() || u.password().is_some(),
    )
}

/// The downloader an engine install or update uses: the same resumable one, with the source budget an engine asset
/// needs. Every candidate address of an asset gets one bounded attempt (10 s to connect, no byte for
/// [`crate::mirrors::SOURCE_READ_TIMEOUT`] means the source failed), so a blocked or dead mirror is left quickly for
/// the next one instead of holding the whole install. Bytes already transferred stay in the partial file, so the next
/// source resumes where the last one stopped.
pub fn engine_asset_config() -> plinth_runtime::DownloaderConfig {
    let mut cfg = plinth_runtime::DownloaderConfig::default();
    cfg.retries_per_endpoint = 1;
    cfg.http.connect_timeout = Duration::from_secs(10);
    cfg.http.read_timeout = crate::mirrors::SOURCE_READ_TIMEOUT;
    cfg
}

/// [`engine_asset_config`] with the proxy the settings name. The engine package goes through the same address the
/// release metadata does, so a proxy that answers the preview cannot be bypassed by the download itself (and an error
/// from that proxy is the download's error, never a silent fall-back to a direct connection).
pub fn engine_asset_config_with_proxy(proxy: Option<&str>) -> plinth_runtime::DownloaderConfig {
    let mut cfg = engine_asset_config();
    cfg.http.proxy = proxy.map(|p| p.to_string());
    cfg
}

/// [`RuntimeDownloader`] for engine files: one source at a time, bounded, as [`engine_asset_config`] describes (the
/// method [`RuntimeDownloader::for_engine_assets`] is the usual entry).
///
/// **Credentials.** `DownloaderConfig::http.token` (a Hugging Face token) is used for one URL at a time and only
/// when that URL is on [`CREDENTIAL_ORIGIN`]; every other URL is fetched with a client that has no token, so a
/// mirror never sees an `Authorization` header, neither in the size probe nor in the download nor in the fallback
/// to the next URL. A redirect to another origin drops the header as well (the HTTP client does that).
pub struct RuntimeDownloader {
    library_root: PathBuf,
    cfg: DownloaderConfig,
    /// Extra origins that count as official (tests only).
    extra_credential_origins: Vec<String>,
    /// Disk budget for the downloads: `None` reads `PLINTH_MAX_NEW_BYTES` as before.
    budget: Option<Option<plinth_runtime::budget::Budget>>,
    /// Started on the first download, so creating a downloader costs nothing.
    rt: std::sync::OnceLock<tokio::runtime::Runtime>,
}

impl RuntimeDownloader {
    /// `library_root` is the library the file goes into; partial files live in its `downloads` folder,
    /// so `dest` must be on the same drive.
    pub fn new(library_root: impl Into<PathBuf>) -> Result<Self> {
        Self::with_config(library_root, DownloaderConfig::default())
    }

    /// The downloader for engine files, with the per-source budget of [`engine_asset_config`].
    pub fn for_engine_assets(library_root: impl Into<PathBuf>) -> Result<Self> {
        Self::with_config(library_root, engine_asset_config())
    }

    pub fn with_config(library_root: impl Into<PathBuf>, cfg: DownloaderConfig) -> Result<Self> {
        Ok(Self { library_root: library_root.into(), cfg, extra_credential_origins: Vec::new(), budget: None, rt: std::sync::OnceLock::new() })
    }

    /// Counts this download's bytes against `budget` (`None` = no limit) instead of reading the environment.
    pub fn with_budget(mut self, budget: Option<plinth_runtime::budget::Budget>) -> Self {
        self.budget = Some(budget);
        self
    }

    /// Treats this origin (`http://127.0.0.1:1234`) like the official one. For tests that prove where a token goes.
    #[doc(hidden)]
    pub fn trust_origin_for_tests(mut self, origin: &str) -> Self {
        self.extra_credential_origins.push(origin.to_string());
        // the runtime's per-request authorizer decides again on every request, so it is told as well (it accepts plain
        // http for loopback origins only)
        self.cfg.http.token_origins.push(origin.to_string());
        self
    }

    fn rt(&self) -> Result<&tokio::runtime::Runtime> {
        if let Some(rt) = self.rt.get() {
            return Ok(rt);
        }
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("plinth-download")
            .build()
            .map_err(|e| Error::Download { url: String::new(), reason: format!("could not start the download runtime: {e}") })?;
        Ok(self.rt.get_or_init(|| rt))
    }

    fn run_once(&self, name: &str, urls: &[String], req: &DownloadRequest, sink: &dyn Progress) -> Result<()> {
        let first = urls.first().cloned().unwrap_or_default();
        let fail = |e: plinth_runtime::Error| match e {
            plinth_runtime::Error::Cancelled => Error::Cancelled,
            plinth_runtime::Error::HashMismatch { expected, actual, .. } => Error::HashMismatch { path: req.dest.clone(), expected, actual },
            other => Error::Download { url: first.clone(), reason: other.to_string() },
        };
        let library = plinth_runtime::Library::open(&self.library_root).map_err(fail)?;
        // the token is kept only for a single official URL
        let mut cfg = self.cfg.clone();
        if !(urls.len() == 1 && gets_credentials(&urls[0], &self.extra_credential_origins)) {
            cfg.http.token = None;
        }
        let (tx, rx) = mpsc::channel::<TaskProgress>();
        let tx = std::sync::Mutex::new(tx);
        let events = Arc::new(FnSink(move |p: &TaskProgress| {
            if let Ok(tx) = tx.lock() {
                let _ = tx.send(p.clone());
            }
        }));
        let dl = match &self.budget {
            Some(b) => plinth_runtime::Downloader::with_budget(library, cfg, events, b.clone()),
            None => plinth_runtime::Downloader::new(library, cfg, events),
        }
        .map_err(fail)?;
        let asset = AssetRequest {
            name: name.to_string(),
            urls: urls.to_vec(),
            sha256: req.expected_sha256.clone(),
            size: req.expected_size,
            dest: req.dest.clone(),
        };
        let rt = self.rt()?;
        let _enter = rt.enter();
        let handle = dl.start_asset(&asset).map_err(fail)?;
        let task = format!("download {name}");
        let forward = |p: TaskProgress| {
            let message = match p.state {
                TaskState::Verifying => Some("checking SHA-256".to_string()),
                _ => p.message.as_ref().map(|m| m.english()).or(p.endpoint.clone().map(|e| format!("from {e}"))),
            };
            sink.event(ProgressEvent { task: task.clone(), done_bytes: p.bytes_done, total_bytes: Some(p.bytes_total.max(req.expected_size)), message });
        };
        let mut cancelled = false;
        let mut publishing = false;
        let mut cancel_seen: Option<std::time::Instant> = None;
        let mut aborted = false;
        while !handle.is_finished() {
            while let Ok(p) = rx.try_recv() {
                if p.state == TaskState::Importing {
                    // The verified partial is being published (or its rollback is restoring an older cache):
                    // aborting here would drop the publication result, including any retained recovery path.
                    publishing = true;
                }
                forward(p);
            }
            if !cancelled && sink.cancelled() {
                cancelled = true;
                cancel_seen = Some(std::time::Instant::now());
                // Ask the task to stop at a safe point and keep the partial/state for a resume; publication
                // and rollback check the same control and finish (or restore) before returning.
                handle.cancel_keep_partial();
            }
            // Before publication starts, a task stuck in a probe that does not watch the control can still
            // be ended after a short grace; once publication/rollback starts it is never aborted.
            if cancelled
                && !publishing
                && !aborted
                && cancel_seen.is_some_and(|at| at.elapsed() >= Duration::from_millis(300))
            {
                handle.abort();
                aborted = true;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let result = rt.block_on(handle.wait());
        while let Ok(p) = rx.try_recv() {
            forward(p);
        }
        match result {
            Ok(_) => Ok(()),
            Err(e) if aborted && cancelled && matches!(&e, plinth_runtime::Error::Internal(_)) => Err(Error::Cancelled),
            Err(e) => Err(fail(e)),
        }
    }
}

impl Drop for RuntimeDownloader {
    fn drop(&mut self) {
        // Dropping a runtime inside async code panics; this may happen when an adapter is dropped there.
        if let Some(rt) = self.rt.take() {
            rt.shutdown_background();
        }
    }
}

impl Downloader for RuntimeDownloader {
    fn download(&self, req: &DownloadRequest, sink: &dyn Progress) -> Result<()> {
        if let Some(parent) = req.dest.parent() {
            std::fs::create_dir_all(parent).at(parent)?;
        }
        let name = req.dest.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "download".into());
        // One URL at a time, in order: the credentials decision is made per URL (see the type's docs). Bytes already
        // written stay in the partial file, so the next URL resumes where the last one stopped.
        let mut attempts: Vec<String> = Vec::new();
        let mut mismatches = 0usize;
        let mut last_mismatch: Option<Error> = None;
        for (i, url) in req.urls.iter().enumerate() {
            let last = i + 1 == req.urls.len();
            match self.run_once(&name, std::slice::from_ref(url), req, sink) {
                Ok(()) => return Ok(()),
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                // The source served different bytes than the pin. The file is quarantined by the downloader; the
                // next URL (the official source is last) starts from nothing.
                Err(e @ Error::HashMismatch { .. }) => {
                    mismatches += 1;
                    attempts.push(format!("{}: the bytes did not match the published size and SHA-256", crate::mirrors::source_label(url)));
                    last_mismatch = Some(e);
                    if !last {
                        sink.event(ProgressEvent {
                            task: format!("download {name}"),
                            done_bytes: 0,
                            total_bytes: Some(req.expected_size),
                            message: Some(format!(
                                "{} gave bytes that do not match the published size and SHA-256; trying the next source",
                                crate::mirrors::source_label(url)
                            )),
                        });
                    }
                }
                Err(e) => attempts.push(format!("{}: {e}", crate::mirrors::source_label(url))),
            }
        }
        match last_mismatch {
            // Every source served bytes that do not match what was published. That is not a network problem, so it is
            // said as the checksum failure it is (the caller words it for the file it wanted).
            Some(m) if mismatches == req.urls.len() => Err(m),
            // Otherwise every source that failed names itself and its cause, in the order they were tried.
            _ => Err(Error::Download { url: req.urls.first().cloned().unwrap_or_default(), reason: attempts.join("; ") }),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::NoProgress;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// Loopback HTTP server whose GET response is held between the headers and the body until `release` is sent.
    /// HEAD answers immediately. This is the deterministic barrier used to create a competing cache entry while the
    /// real `RuntimeDownloader` is still transferring bytes.
    fn serve_gated(body: Vec<u8>) -> (String, std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let (started_tx, started_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let release_rx = Arc::new(std::sync::Mutex::new(release_rx));
        let body_server = body.clone();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { return };
                let (body, started, release) = (body_server.clone(), started_tx.clone(), release_rx.clone());
                std::thread::spawn(move || {
                    let mut r = BufReader::new(s.try_clone().unwrap());
                    let mut head = false;
                    loop {
                        let mut line = String::new();
                        if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                            break;
                        }
                        head |= line.starts_with("HEAD");
                    }
                    let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    if !head {
                        let _ = started.send(());
                        let _ = release.lock().unwrap().recv();
                        let _ = s.write_all(&body);
                    }
                });
            }
        });
        (format!("http://{addr}/gated.bin"), started_rx, release_tx)
    }

    /// HTTP/1.1 server answering every request with the whole body (a server that ignores `Range`).
    fn serve(body: Vec<u8>) -> String {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { return };
                let body = body.clone();
                std::thread::spawn(move || {
                    let mut r = BufReader::new(s.try_clone().unwrap());
                    let mut head = false;
                    loop {
                        let mut line = String::new();
                        if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                            break;
                        }
                        head |= line.starts_with("HEAD");
                    }
                    let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    if !head {
                        let _ = s.write_all(&body);
                    }
                });
            }
        });
        format!("http://{addr}/file.bin")
    }

    fn sha(b: &[u8]) -> String {
        hex::encode(Sha256::digest(b))
    }

    fn request(urls: Vec<String>, dir: &Path, body: &[u8]) -> DownloadRequest {
        DownloadRequest { urls, dest: dir.join("out").join("a.bin"), expected_sha256: sha(body), expected_size: body.len() as u64 }
    }

    #[test]
    fn downloads_verifies_and_skips_when_present() {
        let body = vec![7u8; 100_000];
        let url = serve(body.clone());
        let dir = tempfile::tempdir().unwrap();
        let req = request(vec![url], dir.path(), &body);
        let d = RuntimeDownloader::new(dir.path()).unwrap();
        d.download(&req, &NoProgress).unwrap();
        assert_eq!(std::fs::read(&req.dest).unwrap(), body);
        // a second call finds the verified file and does not fail
        d.download(&req, &NoProgress).unwrap();
    }

    #[test]
    fn a_dead_mirror_falls_through_to_the_next_url() {
        let body = vec![3u8; 50_000];
        let url = serve(body.clone());
        let dir = tempfile::tempdir().unwrap();
        let req = request(vec!["http://127.0.0.1:9/file.bin".into(), url], dir.path(), &body);
        RuntimeDownloader::new(dir.path()).unwrap().download(&req, &NoProgress).unwrap();
        assert_eq!(std::fs::read(&req.dest).unwrap(), body);
    }

    #[test]
    fn bad_hash_leaves_no_file() {
        let body = vec![1u8; 1000];
        let url = serve(body.clone());
        let dir = tempfile::tempdir().unwrap();
        let mut req = request(vec![url], dir.path(), &body);
        req.expected_sha256 = sha(b"other");
        let e = RuntimeDownloader::new(dir.path()).unwrap().download(&req, &NoProgress).unwrap_err();
        assert!(matches!(e, Error::HashMismatch { .. }), "{e}");
        assert!(!req.dest.exists());
    }

    #[test]
    fn a_bad_mirror_is_retried_once_from_the_official_url() {
        let good = vec![5u8; 20_000];
        let evil: Vec<u8> = vec![6u8; 20_000];
        let official = serve(good.clone());
        let mirror = serve(evil);
        let dir = tempfile::tempdir().unwrap();
        let req = request(vec![mirror, official], dir.path(), &good);
        RuntimeDownloader::new(dir.path()).unwrap().download(&req, &NoProgress).unwrap();
        assert_eq!(std::fs::read(&req.dest).unwrap(), good);
    }

    // ---- engine assets: every mirror, then the official address -------------------------------

    /// A mirror that fails does not end the walk, and a mirror that serves the wrong bytes is refused: the next source
    /// is what installs the file. The bytes are the ones the pin (or the signed engine manifest) publishes, so no mirror
    /// can put a different file in the library.
    #[test]
    fn an_engine_asset_walks_bad_then_good_mirror_and_never_trusts_a_tampered_one() {
        let good = vec![4u8; 40_000];
        let m1 = serve(b"a page saying 404, with a body".to_vec());
        let m2 = serve(good.clone());
        let official = serve(good.clone());
        let mirrors = crate::mirrors::EngineMirrors::new([m1, m2]).with_hosts(&["127.0.0.1"]);
        let urls = mirrors.candidates(&official);
        assert_eq!(urls.len(), 3, "{urls:?}");
        let dir = tempfile::tempdir().unwrap();
        let req = DownloadRequest { urls, dest: dir.path().join("a.bin"), expected_sha256: sha(&good), expected_size: good.len() as u64 };
        RuntimeDownloader::for_engine_assets(dir.path()).unwrap().download(&req, &NoProgress).unwrap();
        assert_eq!(std::fs::read(&req.dest).unwrap(), good);

        // A mirror with different bytes, and an official address that does not answer: refused, and the message names
        // every source and what it did. ("Cannot verify" is never the whole answer.)
        let tampered = serve(vec![5u8; 40_000]);
        let dead_official = "http://127.0.0.1:9/official.zip".to_string();
        let mirrors = crate::mirrors::EngineMirrors::new([tampered]).with_hosts(&["127.0.0.1"]);
        let urls = mirrors.candidates(&dead_official);
        assert_eq!(urls.len(), 2, "{urls:?}");
        let req = DownloadRequest { urls, dest: dir.path().join("b.bin"), expected_sha256: sha(&good), expected_size: good.len() as u64 };
        let e = RuntimeDownloader::for_engine_assets(dir.path()).unwrap().download(&req, &NoProgress).unwrap_err();
        let message = e.to_string();
        assert!(!req.dest.exists(), "a file whose bytes were not verified is never left in place");
        assert!(message.contains("127.0.0.1") && message.contains("did not match"), "{message}");
        assert!(message.contains("official.zip"), "{message}");

        // Every source serves the wrong bytes: the checksum failure itself, and still nothing written.
        let one = serve(vec![5u8; 40_000]);
        let two = serve(vec![6u8; 40_000]);
        let mirrors = crate::mirrors::EngineMirrors::new([one]).with_hosts(&["127.0.0.1"]);
        let urls = mirrors.candidates(&two);
        let req = DownloadRequest { urls, dest: dir.path().join("c.bin"), expected_sha256: sha(&good), expected_size: good.len() as u64 };
        let e = RuntimeDownloader::for_engine_assets(dir.path()).unwrap().download(&req, &NoProgress).unwrap_err();
        assert!(matches!(e, Error::HashMismatch { .. }), "{e}");
        assert!(!req.dest.exists());
    }

    #[test]
    fn cancel_stops_the_download() {
        struct Stop(AtomicBool);
        impl Progress for Stop {
            fn event(&self, _: ProgressEvent) {}
            fn cancelled(&self) -> bool {
                self.0.load(Ordering::SeqCst)
            }
        }
        let body = vec![9u8; 10_000];
        // an address that accepts the connection and never answers
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/f.bin", l.local_addr().unwrap());
        let dir = tempfile::tempdir().unwrap();
        let req = request(vec![url], dir.path(), &body);
        let d = RuntimeDownloader::new(dir.path()).unwrap();
        let stop = Stop(AtomicBool::new(true));
        let e = d.download(&req, &stop).unwrap_err();
        assert!(matches!(e, Error::Cancelled), "{e}");
        assert!(!req.dest.exists());
        drop(l);
    }

    // ---- the proxy the settings name ----

    /// A loopback HTTP proxy: it records every request line it is asked for and answers with `status` and `body`. It
    /// never connects anywhere itself, so a request only reaches this process when the client went through it.
    fn serve_proxy(status: u16, body: Vec<u8>) -> (String, Seen) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let seen: Seen = Default::default();
        let seen2 = seen.clone();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { return };
                let (body, seen) = (body.clone(), seen2.clone());
                std::thread::spawn(move || {
                    let mut r = BufReader::new(s.try_clone().unwrap());
                    let (mut first, mut head) = (String::new(), false);
                    loop {
                        let mut line = String::new();
                        if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                            break;
                        }
                        if first.is_empty() {
                            head = line.starts_with("HEAD");
                            first = line.trim().to_string();
                        }
                    }
                    seen.lock().unwrap().push((first, None));
                    let reason = if status == 200 { "OK" } else { "Bad Gateway" };
                    let _ = write!(s, "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    if status == 200 && !head {
                        let _ = s.write_all(&body);
                    }
                });
            }
        });
        (format!("http://{addr}"), seen)
    }

    /// A port nothing listens on: an asset URL has to be `https` unless it is loopback, and a request that bypassed
    /// the proxy would be refused here at once.
    fn dead_origin() -> String {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        drop(l);
        format!("http://{addr}/a.bin")
    }

    /// The engine package is fetched through the proxy the settings name, like the release metadata is: the address
    /// below is a dead one, so the bytes can only arrive through the proxy.
    #[test]
    fn an_engine_asset_goes_through_the_proxy_the_settings_name() {
        let good = vec![9u8; 20_000];
        let (proxy, seen) = serve_proxy(200, good.clone());
        let dir = tempfile::tempdir().unwrap();
        let origin = dead_origin();
        let req = DownloadRequest { urls: vec![origin.clone()], dest: dir.path().join("a.bin"), expected_sha256: sha(&good), expected_size: good.len() as u64 };
        let cfg = engine_asset_config_with_proxy(Some(&proxy));
        assert_eq!(cfg.http.proxy.as_deref(), Some(proxy.as_str()), "the engine asset config carries the settings proxy");
        assert_eq!((cfg.retries_per_endpoint, cfg.http.connect_timeout, cfg.http.read_timeout), (1, Duration::from_secs(10), crate::mirrors::SOURCE_READ_TIMEOUT), "and keeps the budget every engine install uses");
        RuntimeDownloader::with_config(dir.path(), cfg).unwrap().download(&req, &NoProgress).unwrap();
        assert_eq!(std::fs::read(&req.dest).unwrap(), good);
        let seen = seen.lock().unwrap();
        assert!(!seen.is_empty() && seen.iter().all(|(l, _)| l.contains(&origin)), "every request went through the proxy, for the address it was asked for: {seen:?}");
    }

    /// An error from that proxy is the download's error: the origin is a real server here that would serve the bytes
    /// to anyone asking it directly, and it is never asked.
    #[test]
    fn a_proxy_error_is_the_downloads_error_and_never_a_direct_fall_back() {
        let good = vec![6u8; 20_000];
        let (direct, _, direct_seen) = serve_recording(good.clone(), None);
        let (proxy, proxy_seen) = serve_proxy(502, Vec::new());
        let dir = tempfile::tempdir().unwrap();
        let req = DownloadRequest { urls: vec![direct], dest: dir.path().join("a.bin"), expected_sha256: sha(&good), expected_size: good.len() as u64 };
        let e = RuntimeDownloader::with_config(dir.path(), engine_asset_config_with_proxy(Some(&proxy))).unwrap().download(&req, &NoProgress).unwrap_err();
        assert!(!req.dest.exists(), "nothing is written when the proxy refuses: {e}");
        assert!(!proxy_seen.lock().unwrap().is_empty(), "the proxy was asked");
        assert!(direct_seen.lock().unwrap().is_empty(), "and the origin was never asked directly: {:?}", direct_seen.lock().unwrap());
    }

    // ---- credentials ----

    const FAKE_TOKEN: &str = "hf_FAKE_TOKEN_0123456789";

    /// What a recording server saw: the request line and the `Authorization` header (when there was one).
    type Seen = Arc<std::sync::Mutex<Vec<(String, Option<String>)>>>;

    /// Like [`serve`], but remembers every request, and redirects to `redirect` when given.
    fn serve_recording(body: Vec<u8>, redirect: Option<String>) -> (String, String, Seen) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let seen: Seen = Default::default();
        let seen2 = seen.clone();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { return };
                let (body, redirect, seen) = (body.clone(), redirect.clone(), seen2.clone());
                std::thread::spawn(move || {
                    let mut r = BufReader::new(s.try_clone().unwrap());
                    let (mut first, mut auth, mut head) = (String::new(), None, false);
                    loop {
                        let mut line = String::new();
                        if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                            break;
                        }
                        if first.is_empty() {
                            head = line.starts_with("HEAD");
                            first = line.trim().to_string();
                        } else if line.to_ascii_lowercase().starts_with("authorization:") {
                            auth = Some(line.split_once(':').unwrap().1.trim().to_string());
                        }
                    }
                    seen.lock().unwrap().push((first, auth));
                    if let Some(to) = redirect {
                        let _ = write!(s, "HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                        return;
                    }
                    let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    if !head {
                        let _ = s.write_all(&body);
                    }
                });
            }
        });
        (format!("http://{addr}/file.bin"), format!("http://{addr}"), seen)
    }

    fn with_token(dir: &Path) -> RuntimeDownloader {
        let mut cfg = DownloaderConfig::default();
        cfg.http.token = Some(FAKE_TOKEN.into());
        cfg.retries_per_endpoint = 1;
        RuntimeDownloader::with_config(dir, cfg).unwrap()
    }

    fn no_auth(seen: &Seen) {
        let s = seen.lock().unwrap();
        assert!(!s.is_empty(), "the server was never asked");
        assert!(s.iter().all(|(_, a)| a.is_none()), "a token reached a server that is not Hugging Face: {s:?}");
    }

    #[test]
    fn only_the_official_https_origin_may_get_credentials() {
        let none: &[String] = &[];
        assert!(gets_credentials("https://huggingface.co/a/b/resolve/main/x.gguf", none));
        for bad in [
            "http://huggingface.co/a",
            "https://huggingface.co:8443/a",
            "https://huggingface.co.evil.example/a",
            "https://evil.example/huggingface.co",
            "https://hf-mirror.com/a",
            "https://user:pw@huggingface.co/a",
            "https://cdn-lfs.huggingface.co/a",
            "not a url",
            "http://127.0.0.1:1/a",
        ] {
            assert!(!gets_credentials(bad, none), "{bad}");
        }
        assert!(gets_credentials("http://127.0.0.1:5/a", &["http://127.0.0.1:5".to_string()]), "a test origin");
        assert!(!gets_credentials("http://127.0.0.1:6/a", &["http://127.0.0.1:5".to_string()]));
    }

    #[test]
    fn a_mirror_never_sees_the_token_for_the_size_probe_the_download_or_the_fallback() {
        let good = vec![5u8; 30_000];
        let dir = tempfile::tempdir().unwrap();
        // 1. one mirror: the probe and the transfer
        let (url, _, seen) = serve_recording(good.clone(), None);
        let req = request(vec![url.clone()], dir.path(), &good);
        with_token(dir.path()).download(&req, &NoProgress).unwrap();
        assert_eq!(std::fs::read(&req.dest).unwrap(), good);
        assert!(seen.lock().unwrap().len() >= 2, "probe and transfer: {:?}", seen.lock().unwrap());
        no_auth(&seen);

        // 2. a dead mirror, a mirror with wrong bytes, then a mirror that is right: nobody gets the token
        let dir2 = tempfile::tempdir().unwrap();
        let (bad_url, _, bad_seen) = serve_recording(vec![6u8; 30_000], None);
        let (ok_url, _, ok_seen) = serve_recording(good.clone(), None);
        let req = request(vec!["http://127.0.0.1:9/file.bin".into(), bad_url, ok_url], dir2.path(), &good);
        with_token(dir2.path()).download(&req, &NoProgress).unwrap();
        assert_eq!(std::fs::read(&req.dest).unwrap(), good);
        no_auth(&bad_seen);
        no_auth(&ok_seen);
    }

    #[test]
    fn the_token_goes_to_the_official_origin_and_stops_at_a_redirect_to_another_origin() {
        let good = vec![8u8; 20_000];
        let dir = tempfile::tempdir().unwrap();
        let (cdn_url, _, cdn_seen) = serve_recording(good.clone(), None);
        let (official_url, official_origin, official_seen) = serve_recording(Vec::new(), Some(cdn_url));
        let req = request(vec![official_url], dir.path(), &good);
        with_token(dir.path()).trust_origin_for_tests(&official_origin).download(&req, &NoProgress).unwrap();
        assert_eq!(std::fs::read(&req.dest).unwrap(), good);
        let o = official_seen.lock().unwrap();
        // (the runtime's plain `HEAD` size check carries none; the transfer itself does)
        assert!(o.iter().any(|(l, a)| l.starts_with("GET") && a.as_deref() == Some(&format!("Bearer {FAKE_TOKEN}"))), "the official origin gets the token: {o:?}");
        assert!(o.iter().all(|(_, a)| a.as_deref().is_none_or(|a| a == format!("Bearer {FAKE_TOKEN}"))), "{o:?}");
        no_auth(&cdn_seen);
    }

    #[test]
    fn a_mirror_that_redirects_to_the_official_origin_does_not_hand_it_a_token_either() {
        // the request to the mirror carried no token, so there is none to forward after the redirect
        let good = vec![4u8; 10_000];
        let dir = tempfile::tempdir().unwrap();
        let (official_url, official_origin, official_seen) = serve_recording(good.clone(), None);
        let (mirror_url, _, mirror_seen) = serve_recording(Vec::new(), Some(official_url));
        let req = request(vec![mirror_url], dir.path(), &good);
        with_token(dir.path()).trust_origin_for_tests(&official_origin).download(&req, &NoProgress).unwrap();
        no_auth(&mirror_seen);
        no_auth(&official_seen);
    }
    #[test]
    fn a_remote_cloud_placeholder_is_verified_after_the_precheck_allows_content_access() {
        use crate::reparse::testing;
        let tag = 0x9000_001Au32; // IO_REPARSE_TAG_CLOUD
        let good = vec![7u8; 4096];
        let tampered = vec![9u8; good.len()];
        let dir = tempfile::tempdir().unwrap();
        let req = request(vec!["http://127.0.0.1:9/cached.zip".into()], dir.path(), &good);
        std::fs::create_dir_all(req.dest.parent().unwrap()).unwrap();
        std::fs::write(&req.dest, &good).unwrap();
        let downloader = RuntimeDownloader::for_engine_assets(dir.path()).unwrap();
        // After the budget/space gate has allowed the install, the downloader still verifies the
        // placeholder's exact size and SHA-256 before reusing it (no network on a valid cache).
        testing::with_remote_placeholder(&req.dest, tag, || downloader.download(&req, &NoProgress)).unwrap();
        assert_eq!(std::fs::read(&req.dest).unwrap(), good);
        // A corrupted placeholder is not reused: it is fetched again and the verified bytes replace it.
        std::fs::write(&req.dest, &tampered).unwrap();
        let url = serve(good.clone());
        let req = request(vec![url], dir.path(), &good);
        testing::with_remote_placeholder(&req.dest, tag, || downloader.download(&req, &NoProgress)).unwrap();
        assert_eq!(std::fs::read(&req.dest).unwrap(), good);
    }

    #[test]
    fn a_cached_archive_is_reused_only_after_its_size_and_digest_are_verified() {
        let good = vec![7u8; 4096];
        let tampered = vec![9u8; good.len()];
        let dir = tempfile::tempdir().unwrap();
        let req = request(vec!["http://127.0.0.1:9/cached.zip".into()], dir.path(), &good);
        std::fs::create_dir_all(req.dest.parent().unwrap()).unwrap();
        std::fs::write(&req.dest, &good).unwrap();

        let downloader = RuntimeDownloader::for_engine_assets(dir.path()).unwrap();
        downloader.download(&req, &NoProgress).unwrap();
        assert_eq!(std::fs::read(&req.dest).unwrap(), good, "a verified cached archive is reused unchanged without a network request");

        // Same size, different digest: the cache must be checked again, never trusted by name or length.
        std::fs::write(&req.dest, &tampered).unwrap();
        let url = serve(good.clone());
        let req = request(vec![url], dir.path(), &good);
        downloader.download(&req, &NoProgress).unwrap();
        assert_eq!(std::fs::read(&req.dest).unwrap(), good, "a tampered cache is not reused; the verified bytes replace it");
    }

    // ---- PR #366 P2: protection must hold through RuntimeDownloader's final publication ----

    use plinth_runtime::cache_guard::test_hooks;

    const TAG_UNKNOWN: u32 = 0x8000_0017;
    const TAG_CLOUD: u32 = 0x9000_001A;
    const REPARSE: u32 = 0x400;
    const RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;
    const OCCUPANT: &[u8] = b"protected cache occupant keep 91f2";

    struct HookGate {
        entered: std::sync::Mutex<bool>,
        release: std::sync::Mutex<bool>,
        entered_cv: std::sync::Condvar,
        release_cv: std::sync::Condvar,
    }

    impl HookGate {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                entered: std::sync::Mutex::new(false),
                release: std::sync::Mutex::new(false),
                entered_cv: std::sync::Condvar::new(),
                release_cv: std::sync::Condvar::new(),
            })
        }

        fn enter_and_wait(&self) {
            *self.entered.lock().unwrap() = true;
            self.entered_cv.notify_all();
            let mut released = self.release.lock().unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while !*released {
                let left = deadline.saturating_duration_since(std::time::Instant::now());
                if left.is_zero() {
                    break;
                }
                released = self.release_cv.wait_timeout(released, left).unwrap().0;
            }
        }

        fn wait_entered(&self) {
            let mut entered = self.entered.lock().unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while !*entered {
                let left = deadline.saturating_duration_since(std::time::Instant::now());
                assert!(!left.is_zero(), "the publication hook was not reached");
                entered = self.entered_cv.wait_timeout(entered, left).unwrap().0;
            }
        }

        fn release(&self) {
            *self.release.lock().unwrap() = true;
            self.release_cv.notify_all();
        }
    }

    struct FlagSink {
        cancel: Arc<AtomicBool>,
        observed: Arc<AtomicBool>,
    }

    impl Progress for FlagSink {
        fn event(&self, _: ProgressEvent) {}
        fn cancelled(&self) -> bool {
            let cancelled = self.cancel.load(Ordering::SeqCst);
            if cancelled {
                self.observed.store(true, Ordering::SeqCst);
            }
            cancelled
        }
    }

    fn replaced_backups(dest: &Path) -> Vec<std::path::PathBuf> {
        let parent = dest.parent().unwrap();
        let prefix = format!(".{}.replaced-", dest.file_name().unwrap().to_string_lossy());
        let mut out: Vec<std::path::PathBuf> = std::fs::read_dir(parent)
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.path())
                    .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(&prefix)))
                    .collect()
            })
            .unwrap_or_default();
        out.sort();
        out
    }

    fn download_parts(root: &Path) -> Vec<std::path::PathBuf> {
        let downloads = root.join("downloads");
        let mut out: Vec<std::path::PathBuf> = std::fs::read_dir(downloads)
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.path())
                    .filter(|p| {
                        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                        name.ends_with(".part") || name.ends_with(".part.json")
                    })
                    .collect()
            })
            .unwrap_or_default();
        out.sort();
        out
    }

    #[cfg(windows)]
    fn make_directory_link(link: &Path, target: &Path) -> bool {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("cmd")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(link)
            .arg(target)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(0x0800_0000)
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    #[cfg(unix)]
    fn make_directory_link(link: &Path, target: &Path) -> bool {
        std::os::unix::fs::symlink(target, link).is_ok()
    }

    #[test]
    fn protected_unknown_tag_created_during_download_is_preserved_without_read() {
        use crate::reparse::testing::{with_rule, SyntheticReparse};
        let body = vec![7u8; 4096];
        let (url, started, release) = serve_gated(body.clone());
        let dir = tempfile::tempdir().unwrap();
        let req = request(vec![url], dir.path(), &body);
        let dest = req.dest.clone();
        test_hooks::reset_content_reads(&dest);
        let created = Arc::new(AtomicBool::new(false));
        let rule_dest = dest.clone();
        let rule_created = created.clone();
        let rule = move |p: &Path| {
            (p == rule_dest && rule_created.load(Ordering::SeqCst)).then_some(SyntheticReparse::Tag(TAG_UNKNOWN))
        };
        let helper_dest = dest.clone();
        let helper_created = created.clone();
        let helper = std::thread::spawn(move || {
            started.recv_timeout(Duration::from_secs(10)).unwrap();
            std::fs::create_dir_all(helper_dest.parent().unwrap()).unwrap();
            std::fs::write(&helper_dest, OCCUPANT).unwrap();
            helper_created.store(true, Ordering::SeqCst);
            release.send(()).unwrap();
        });
        let downloader = RuntimeDownloader::for_engine_assets(dir.path()).unwrap();
        let res = with_rule(rule, || downloader.download(&req, &NoProgress));
        helper.join().unwrap();
        assert_eq!(std::fs::read(&dest).ok().as_deref(), Some(OCCUPANT), "protected entry bytes must survive: res={res:?}");
        assert!(res.is_err(), "publishing over a protected cache entry must fail closed: {res:?}");
        assert_eq!(test_hooks::content_reads(&dest), 0, "a protected entry must not have its content read");
        assert!(replaced_backups(&dest).is_empty());
    }

    #[test]
    fn concurrent_plain_file_created_during_download_is_preserved() {
        let body = vec![7u8; 4096];
        let (url, started, release) = serve_gated(body.clone());
        let dir = tempfile::tempdir().unwrap();
        let req = request(vec![url], dir.path(), &body);
        let dest = req.dest.clone();
        let helper_dest = dest.clone();
        let helper = std::thread::spawn(move || {
            started.recv_timeout(Duration::from_secs(10)).unwrap();
            std::fs::create_dir_all(helper_dest.parent().unwrap()).unwrap();
            std::fs::write(&helper_dest, OCCUPANT).unwrap();
            release.send(()).unwrap();
        });
        let downloader = RuntimeDownloader::for_engine_assets(dir.path()).unwrap();
        let res = downloader.download(&req, &NoProgress);
        helper.join().unwrap();
        assert_eq!(std::fs::read(&dest).ok().as_deref(), Some(OCCUPANT), "a concurrent plain file must survive: res={res:?}");
        let err = res.unwrap_err().to_string();
        assert!(err.contains(&dest.to_string_lossy().to_string()), "{err}");
        assert!(replaced_backups(&dest).is_empty());
    }

    #[test]
    fn protected_unknown_tag_present_before_download_is_refused_without_read() {
        use crate::reparse::testing::with_tag;
        let body = vec![7u8; 4096];
        let url = serve(body.clone());
        let dir = tempfile::tempdir().unwrap();
        let req = request(vec![url], dir.path(), &body);
        std::fs::create_dir_all(req.dest.parent().unwrap()).unwrap();
        std::fs::write(&req.dest, OCCUPANT).unwrap();
        test_hooks::reset_content_reads(&req.dest);
        let downloader = RuntimeDownloader::for_engine_assets(dir.path()).unwrap();
        let res = with_tag(&req.dest, TAG_UNKNOWN, || downloader.download(&req, &NoProgress));
        assert_eq!(std::fs::read(&req.dest).ok().as_deref(), Some(OCCUPANT), "protected entry must not be replaced: res={res:?}");
        assert!(res.is_err(), "a protected entry must be refused before any download: {res:?}");
        assert_eq!(test_hooks::content_reads(&req.dest), 0, "a protected entry must not be read");
        assert!(replaced_backups(&req.dest).is_empty());
    }

    #[test]
    fn link_created_during_download_is_left_in_place_and_target_preserved() {
        let body = vec![7u8; 4096];
        let (url, started, release) = serve_gated(body.clone());
        let dir = tempfile::tempdir().unwrap();
        let req = request(vec![url], dir.path(), &body);
        let dest = req.dest.clone();
        let target_dir = dir.path().join("link-target");
        std::fs::create_dir_all(&target_dir).unwrap();
        let target_file = target_dir.join("keep.txt");
        std::fs::write(&target_file, b"link target keep 76aa").unwrap();
        let helper_dest = dest.clone();
        let helper_target = target_file.clone();
        let helper = std::thread::spawn(move || {
            started.recv_timeout(Duration::from_secs(10)).unwrap();
            std::fs::create_dir_all(helper_dest.parent().unwrap()).unwrap();
            let file_link = {
                #[cfg(windows)]
                {
                    std::os::windows::fs::symlink_file(&helper_target, &helper_dest).is_ok()
                }
                #[cfg(unix)]
                {
                    std::os::unix::fs::symlink(&helper_target, &helper_dest).is_ok()
                }
                #[cfg(not(any(windows, unix)))]
                {
                    false
                }
            };
            if !file_link {
                let target_dir = helper_target.parent().unwrap();
                assert!(make_directory_link(&helper_dest, target_dir), "could not create a link at the cache path");
            }
            release.send(()).unwrap();
        });
        let downloader = RuntimeDownloader::for_engine_assets(dir.path()).unwrap();
        let res = downloader.download(&req, &NoProgress);
        helper.join().unwrap();
        assert!(res.is_err(), "a link at the cache path must be refused: {res:?}");
        let meta = std::fs::symlink_metadata(&dest).unwrap();
        assert!(crate::reparse::metadata_is_link(&dest, &meta), "the link itself must remain at the cache path");
        assert_eq!(std::fs::read(&target_file).unwrap(), b"link target keep 76aa", "the link target's bytes must be untouched");
        assert!(replaced_backups(&dest).is_empty());
    }

    #[test]
    fn remote_cloud_entry_created_during_download_is_preserved_without_content_read() {
        use crate::reparse::testing::{with_rule, SyntheticReparse};
        let body = vec![7u8; 4096];
        let (url, started, release) = serve_gated(body.clone());
        let dir = tempfile::tempdir().unwrap();
        let req = request(vec![url], dir.path(), &body);
        let dest = req.dest.clone();
        test_hooks::reset_content_reads(&dest);
        let created = Arc::new(AtomicBool::new(false));
        let rule_dest = dest.clone();
        let rule_created = created.clone();
        let rule = move |p: &Path| {
            (p == rule_dest && rule_created.load(Ordering::SeqCst)).then_some(SyntheticReparse::TagWithAttributes {
                tag: TAG_CLOUD,
                attributes: REPARSE | RECALL_ON_DATA_ACCESS,
            })
        };
        let helper_dest = dest.clone();
        let helper_created = created.clone();
        let helper = std::thread::spawn(move || {
            started.recv_timeout(Duration::from_secs(10)).unwrap();
            std::fs::create_dir_all(helper_dest.parent().unwrap()).unwrap();
            std::fs::write(&helper_dest, OCCUPANT).unwrap();
            helper_created.store(true, Ordering::SeqCst);
            release.send(()).unwrap();
        });
        let downloader = RuntimeDownloader::for_engine_assets(dir.path()).unwrap();
        let res = with_rule(rule, || downloader.download(&req, &NoProgress));
        helper.join().unwrap();
        assert_eq!(std::fs::read(&dest).ok().as_deref(), Some(OCCUPANT), "a remote cloud entry that appeared must survive: res={res:?}");
        assert!(res.is_err(), "a remote cloud entry that appeared must not be replaced: {res:?}");
        assert_eq!(test_hooks::content_reads(&dest), 0, "publication must not read cloud content");
        assert!(replaced_backups(&dest).is_empty());
    }

    #[test]
    fn plain_file_created_at_final_commit_boundary_is_preserved() {
        let body = vec![7u8; 4096];
        let dir = tempfile::tempdir().unwrap();
        let req = request(vec![serve(body.clone())], dir.path(), &body);
        let dest = req.dest.clone();
        let gate = HookGate::new();
        let gate_h = gate.clone();
        test_hooks::pause_before_commit(&dest, move || gate_h.enter_and_wait());
        let downloader = RuntimeDownloader::for_engine_assets(dir.path()).unwrap();
        let req_t = req.clone();
        let handle = std::thread::spawn(move || downloader.download(&req_t, &NoProgress));
        gate.wait_entered();
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&dest, OCCUPANT).unwrap();
        gate.release();
        let res = handle.join().unwrap();
        assert!(res.is_err(), "a file inserted after the checks must not be overwritten: {res:?}");
        assert_eq!(std::fs::read(&dest).unwrap(), OCCUPANT);
        assert!(replaced_backups(&dest).is_empty());
    }

    #[test]
    fn protected_item_created_at_final_commit_boundary_is_preserved() {
        use crate::reparse::testing::{with_rule, SyntheticReparse};
        let body = vec![7u8; 4096];
        let dir = tempfile::tempdir().unwrap();
        let req = request(vec![serve(body.clone())], dir.path(), &body);
        let dest = req.dest.clone();
        test_hooks::reset_content_reads(&dest);
        let created = Arc::new(AtomicBool::new(false));
        let rule_dest = dest.clone();
        let rule_created = created.clone();
        let rule = move |p: &Path| {
            (p == rule_dest && rule_created.load(Ordering::SeqCst)).then_some(SyntheticReparse::Tag(TAG_UNKNOWN))
        };
        let gate = HookGate::new();
        let gate_h = gate.clone();
        let created_main = created.clone();
        let dest_main = dest.clone();
        with_rule(rule, move || {
            test_hooks::pause_before_commit(&dest_main, move || gate_h.enter_and_wait());
            let downloader = RuntimeDownloader::for_engine_assets(dir.path()).unwrap();
            let req_t = req.clone();
            let handle = std::thread::spawn(move || downloader.download(&req_t, &NoProgress));
            gate.wait_entered();
            std::fs::create_dir_all(dest_main.parent().unwrap()).unwrap();
            std::fs::write(&dest_main, OCCUPANT).unwrap();
            created_main.store(true, Ordering::SeqCst);
            gate.release();
            let res = handle.join().unwrap();
            assert!(res.is_err(), "a protected item inserted at the commit boundary must not be overwritten: {res:?}");
            assert_eq!(std::fs::read(&dest_main).unwrap(), OCCUPANT);
            assert_eq!(test_hooks::content_reads(&dest_main), 0, "the protected item must not be read");
            assert!(replaced_backups(&dest_main).is_empty());
        });
    }

    #[test]
    fn corrupt_cache_is_replaced_cleanly_and_verified_cache_is_reused() {
        let body = vec![7u8; 4096];
        let dir = tempfile::tempdir().unwrap();
        let req = request(vec![serve(body.clone())], dir.path(), &body);
        std::fs::create_dir_all(req.dest.parent().unwrap()).unwrap();
        std::fs::write(&req.dest, vec![9u8; body.len()]).unwrap();
        let downloader = RuntimeDownloader::for_engine_assets(dir.path()).unwrap();
        downloader.download(&req, &NoProgress).unwrap();
        assert_eq!(std::fs::read(&req.dest).unwrap(), body, "a corrupted local cache is replaced by the verified download");
        assert!(replaced_backups(&req.dest).is_empty(), "the parked old cache is cleaned after a successful commit");
        assert!(download_parts(dir.path()).is_empty(), "partial and state files are cleaned after success");

        let mut reuse = req.clone();
        reuse.urls = vec!["http://127.0.0.1:9/never".into()];
        downloader.download(&reuse, &NoProgress).unwrap();
        assert_eq!(std::fs::read(&req.dest).unwrap(), body, "a verified local cache is reused without network access");
        assert!(replaced_backups(&req.dest).is_empty());

        std::fs::write(&req.dest, vec![8u8; 123]).unwrap();
        let req_small = request(vec![serve(body.clone())], dir.path(), &body);
        downloader.download(&req_small, &NoProgress).unwrap();
        assert_eq!(std::fs::read(&req_small.dest).unwrap(), body, "a wrong-size corrupted cache is replaced too");
        assert!(replaced_backups(&req_small.dest).is_empty());
        assert!(download_parts(dir.path()).is_empty());
    }

    #[test]
    fn corrupt_cache_replaced_during_download_is_preserved() {
        let body = vec![7u8; 4096];
        let corrupt = vec![9u8; body.len()];
        let (url, started, release) = serve_gated(body.clone());
        let dir = tempfile::tempdir().unwrap();
        let req = request(vec![url], dir.path(), &body);
        std::fs::create_dir_all(req.dest.parent().unwrap()).unwrap();
        std::fs::write(&req.dest, &corrupt).unwrap();
        let saved = req.dest.parent().unwrap().join("saved-old-cache.bin");
        let helper_dest = req.dest.clone();
        let helper_saved = saved.clone();
        let helper = std::thread::spawn(move || {
            started.recv_timeout(Duration::from_secs(10)).unwrap();
            std::fs::rename(&helper_dest, &helper_saved).unwrap();
            std::fs::write(&helper_dest, OCCUPANT).unwrap();
            release.send(()).unwrap();
        });
        let downloader = RuntimeDownloader::for_engine_assets(dir.path()).unwrap();
        let res = downloader.download(&req, &NoProgress);
        helper.join().unwrap();
        assert!(res.is_err(), "a cache entry replaced during the download must not be overwritten: {res:?}");
        assert_eq!(std::fs::read(&req.dest).unwrap(), OCCUPANT);
        assert_eq!(std::fs::read(&saved).unwrap(), corrupt);
        assert!(replaced_backups(&req.dest).is_empty());
    }

    #[test]
    fn competitor_after_parking_keeps_old_cache_named_for_recovery() {
        let body = vec![7u8; 4096];
        let corrupt = vec![9u8; body.len()];
        let dir = tempfile::tempdir().unwrap();
        let req = request(vec![serve(body.clone())], dir.path(), &body);
        std::fs::create_dir_all(req.dest.parent().unwrap()).unwrap();
        std::fs::write(&req.dest, &corrupt).unwrap();
        let gate = HookGate::new();
        let gate_h = gate.clone();
        test_hooks::pause_before_commit(&req.dest, move || gate_h.enter_and_wait());
        let downloader = RuntimeDownloader::for_engine_assets(dir.path()).unwrap();
        let req_t = req.clone();
        let handle = std::thread::spawn(move || downloader.download(&req_t, &NoProgress));
        gate.wait_entered();
        std::fs::write(&req.dest, OCCUPANT).unwrap();
        gate.release();
        let err = handle.join().unwrap().unwrap_err().to_string();
        let backups = replaced_backups(&req.dest);
        assert_eq!(backups.len(), 1, "the old cache stays in one named hidden recovery copy: {err}");
        assert!(err.contains(&req.dest.to_string_lossy().to_string()), "{err}");
        assert!(err.contains(&backups[0].to_string_lossy().to_string()), "the error names the recovery copy: {err}");
        assert_eq!(std::fs::read(&req.dest).unwrap(), OCCUPANT, "the competing item is untouched");
        assert_eq!(std::fs::read(&backups[0]).unwrap(), corrupt, "the previous cache bytes remain recoverable");
    }

    #[test]
    fn cancel_at_final_commit_restores_old_cache_and_resumes_without_refetch() {
        let body = vec![7u8; 4096];
        let corrupt = vec![9u8; body.len()];
        let dir = tempfile::tempdir().unwrap();
        let req = request(vec![serve(body.clone())], dir.path(), &body);
        std::fs::create_dir_all(req.dest.parent().unwrap()).unwrap();
        std::fs::write(&req.dest, &corrupt).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let observed = Arc::new(AtomicBool::new(false));
        let gate = HookGate::new();
        let gate_h = gate.clone();
        let cancel_h = cancel.clone();
        test_hooks::pause_before_commit(&req.dest, move || {
            cancel_h.store(true, Ordering::SeqCst);
            gate_h.enter_and_wait();
        });
        let downloader = RuntimeDownloader::for_engine_assets(dir.path()).unwrap();
        let req_t = req.clone();
        let sink = FlagSink { cancel: cancel.clone(), observed: observed.clone() };
        let handle = std::thread::spawn(move || downloader.download(&req_t, &sink));
        gate.wait_entered();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !observed.load(Ordering::SeqCst) {
            assert!(std::time::Instant::now() < deadline, "the downloader never observed cancellation");
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(20));
        gate.release();
        let res = handle.join().unwrap();
        assert!(matches!(res, Err(Error::Cancelled)), "expected cancellation at the commit boundary, got {res:?}");
        assert_eq!(std::fs::read(&req.dest).unwrap(), corrupt, "the old cache is restored after cancellation");
        assert!(replaced_backups(&req.dest).is_empty());
        let parts = download_parts(dir.path());
        assert!(parts.iter().any(|p| p.to_string_lossy().ends_with(".part")), "the verified partial is kept for resume: {parts:?}");
        assert!(parts.iter().any(|p| p.to_string_lossy().ends_with(".part.json")), "the resume state is kept: {parts:?}");

        let mut retry = req.clone();
        retry.urls = vec!["http://127.0.0.1:9/never".into()];
        let downloader = RuntimeDownloader::for_engine_assets(dir.path()).unwrap();
        downloader.download(&retry, &NoProgress).unwrap();
        assert_eq!(std::fs::read(&req.dest).unwrap(), body, "the complete partial is verified and published without a new network request");
        assert!(replaced_backups(&req.dest).is_empty());
        assert!(download_parts(dir.path()).is_empty());
    }

    #[test]
    fn disk_budget_refusal_keeps_the_asset_cache_untouched() {
        use plinth_runtime::budget::Budget;
        let body = vec![7u8; 4096];
        let dir = tempfile::tempdir().unwrap();
        let req = request(vec!["http://127.0.0.1:9/budget.bin".into()], dir.path(), &body);
        let downloader = RuntimeDownloader::for_engine_assets(dir.path())
            .unwrap()
            .with_budget(Some(Budget::new(dir.path(), 100)));
        let err = downloader.download(&req, &NoProgress).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("Disk budget") && msg.contains("PLINTH_MAX_NEW_BYTES"), "{msg}");
        assert!(!req.dest.exists());
        assert!(download_parts(dir.path()).is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn real_windows_handle_on_corrupt_cache_is_waited_for_then_publish_succeeds() {
        use std::os::windows::fs::OpenOptionsExt;
        let body = vec![7u8; 4096];
        let corrupt = vec![9u8; body.len()];
        let (url, started, release) = serve_gated(body.clone());
        let dir = tempfile::tempdir().unwrap();
        let req = request(vec![url], dir.path(), &body);
        std::fs::create_dir_all(req.dest.parent().unwrap()).unwrap();
        std::fs::write(&req.dest, &corrupt).unwrap();
        let helper_dest = req.dest.clone();
        let helper = std::thread::spawn(move || {
            started.recv_timeout(Duration::from_secs(10)).unwrap();
            let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(&helper_dest).unwrap();
            release.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(300));
            drop(held);
        });
        let t0 = std::time::Instant::now();
        let downloader = RuntimeDownloader::for_engine_assets(dir.path()).unwrap();
        downloader.download(&req, &NoProgress).unwrap();
        let waited = t0.elapsed();
        helper.join().unwrap();
        assert!(waited >= Duration::from_millis(200), "the final publication did not wait for the transient real handle: {waited:?}");
        assert_eq!(std::fs::read(&req.dest).unwrap(), body);
        assert!(replaced_backups(&req.dest).is_empty());
        assert!(download_parts(dir.path()).is_empty());
    }

    /// HTTP/1.1 server supporting `HEAD`, `Range` and a slow stream for cancellation/resume tests.
    fn serve_ranged(body: Vec<u8>, chunk: usize, pause: Duration) -> (String, Arc<std::sync::Mutex<Vec<String>>>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let seen: Arc<std::sync::Mutex<Vec<String>>> = Default::default();
        let seen2 = seen.clone();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { return };
                let (body, seen) = (body.clone(), seen2.clone());
                std::thread::spawn(move || {
                    let mut r = BufReader::new(s.try_clone().unwrap());
                    let (mut first, mut head, mut range) = (String::new(), false, None::<String>);
                    loop {
                        let mut line = String::new();
                        if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                            break;
                        }
                        if first.is_empty() {
                            head = line.starts_with("HEAD");
                            first = line.trim().to_string();
                        } else if let Some(rest) = line.to_ascii_lowercase().strip_prefix("range:") {
                            range = Some(rest.trim().to_string());
                        }
                    }
                    let total = body.len();
                    if first.starts_with("GET") {
                        seen.lock().unwrap().push(range.clone().unwrap_or_default());
                    }
                    if head {
                        let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n");
                        return;
                    }
                    let (start, end) = match range.as_deref().and_then(|v| v.strip_prefix("bytes=")).and_then(|v| v.split_once('-')) {
                        Some((a, b)) => {
                            let start = a.parse::<usize>().unwrap_or(0).min(total);
                            let end = if b.is_empty() { total } else { b.parse::<usize>().map(|n| n + 1).unwrap_or(total).min(total) };
                            (start, end.max(start))
                        }
                        None => (0, total),
                    };
                    if start >= total || end <= start {
                        let _ = write!(s, "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{total}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                        return;
                    }
                    if range.is_some() {
                        let _ = write!(
                            s,
                            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {}-{}/{total}\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n",
                            start,
                            end - 1,
                            end - start
                        );
                    } else {
                        let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n", end - start);
                    }
                    let mut pos = start;
                    while pos < end {
                        let stop = (pos + chunk).min(end);
                        if s.write_all(&body[pos..stop]).is_err() {
                            return;
                        }
                        pos = stop;
                        std::thread::sleep(pause);
                    }
                });
            }
        });
        (format!("http://{addr}/ranged.bin"), seen)
    }

    #[test]
    fn hydration_during_cache_verification_is_reused_and_corrupt_cache_is_replaced() {
        use crate::reparse::testing::{with_rule, SyntheticReparse};
        let good = vec![7u8; 4096];
        let dir = tempfile::tempdir().unwrap();
        let req = request(vec!["http://127.0.0.1:9/never".into()], dir.path(), &good);
        std::fs::create_dir_all(req.dest.parent().unwrap()).unwrap();
        std::fs::write(&req.dest, &good).unwrap();
        test_hooks::reset_content_reads(&req.dest);
        let lookups = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let rule_lookups = lookups.clone();
        let rule_dest = req.dest.clone();
        let rule = move |p: &Path| {
            if p != rule_dest {
                return None;
            }
            let n = rule_lookups.fetch_add(1, Ordering::SeqCst);
            Some(if n == 0 {
                SyntheticReparse::TagWithAttributes { tag: TAG_CLOUD, attributes: REPARSE | RECALL_ON_DATA_ACCESS }
            } else {
                SyntheticReparse::Tag(TAG_CLOUD)
            })
        };
        let downloader = RuntimeDownloader::for_engine_assets(dir.path()).unwrap();
        let res = with_rule(rule, || downloader.download(&req, &NoProgress));
        assert!(res.is_ok(), "hydration from CloudRemote to Local during verification must allow reuse: {res:?}");
        assert_eq!(std::fs::read(&req.dest).unwrap(), good);
        assert_eq!(test_hooks::content_reads(&req.dest), 1, "the hydrated cache is verified by content once");

        let tampered = vec![9u8; good.len()];
        std::fs::write(&req.dest, &tampered).unwrap();
        test_hooks::reset_content_reads(&req.dest);
        let req2 = request(vec![serve(good.clone())], dir.path(), &good);
        let lookups2 = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let rule_lookups2 = lookups2.clone();
        let rule_dest2 = req2.dest.clone();
        let rule2 = move |p: &Path| {
            if p != rule_dest2 {
                return None;
            }
            let n = rule_lookups2.fetch_add(1, Ordering::SeqCst);
            Some(if n == 0 {
                SyntheticReparse::TagWithAttributes { tag: TAG_CLOUD, attributes: REPARSE | RECALL_ON_DATA_ACCESS }
            } else {
                SyntheticReparse::Tag(TAG_CLOUD)
            })
        };
        let res2 = with_rule(rule2, || downloader.download(&req2, &NoProgress));
        assert!(res2.is_ok(), "a corrupt CloudRemote that becomes Local during verification must be replaceable: {res2:?}");
        assert_eq!(std::fs::read(&req2.dest).unwrap(), good);
        assert_eq!(test_hooks::content_reads(&req2.dest), 1, "verification reads the old cache once, not again for publication");
        assert!(replaced_backups(&req2.dest).is_empty());
    }

    #[test]
    fn cancel_with_competing_destination_reports_retained_recovery_path() {
        let body = vec![7u8; 4096];
        let corrupt = vec![9u8; body.len()];
        let dir = tempfile::tempdir().unwrap();
        let req = request(vec![serve(body.clone())], dir.path(), &body);
        std::fs::create_dir_all(req.dest.parent().unwrap()).unwrap();
        std::fs::write(&req.dest, &corrupt).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let observed = Arc::new(AtomicBool::new(false));
        let gate = HookGate::new();
        let gate_h = gate.clone();
        test_hooks::pause_before_commit(&req.dest, move || gate_h.enter_and_wait());
        let downloader = RuntimeDownloader::for_engine_assets(dir.path()).unwrap();
        let req_t = req.clone();
        let sink = FlagSink { cancel: cancel.clone(), observed: observed.clone() };
        let handle = std::thread::spawn(move || downloader.download(&req_t, &sink));
        gate.wait_entered();
        std::fs::write(&req.dest, OCCUPANT).unwrap();
        cancel.store(true, Ordering::SeqCst);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !observed.load(Ordering::SeqCst) {
            assert!(std::time::Instant::now() < deadline, "the downloader never observed cancellation");
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(30));
        gate.release();
        let err = handle.join().unwrap().unwrap_err().to_string();
        let backups = replaced_backups(&req.dest);
        assert_eq!(backups.len(), 1, "the old cache stays in one named recovery copy: {err}");
        assert!(err.contains(&backups[0].to_string_lossy().to_string()), "cancellation must report the retained recovery copy: {err}");
        assert_eq!(std::fs::read(&req.dest).unwrap(), OCCUPANT, "the competing item is untouched");
        assert_eq!(std::fs::read(&backups[0]).unwrap(), corrupt, "the previous cache bytes remain recoverable");
    }

    #[cfg(windows)]
    #[test]
    fn cancel_waits_for_delayed_rollback_instead_of_aborting_after_300ms() {
        use std::os::windows::fs::OpenOptionsExt;
        let body = vec![7u8; 4096];
        let corrupt = vec![9u8; body.len()];
        let dir = tempfile::tempdir().unwrap();
        let req = request(vec![serve(body.clone())], dir.path(), &body);
        std::fs::create_dir_all(req.dest.parent().unwrap()).unwrap();
        std::fs::write(&req.dest, &corrupt).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let observed = Arc::new(AtomicBool::new(false));
        let gate = HookGate::new();
        let gate_h = gate.clone();
        let held: Arc<std::sync::Mutex<Option<std::fs::File>>> = Arc::new(std::sync::Mutex::new(None));
        let held_h = held.clone();
        let hook_dest = req.dest.clone();
        test_hooks::pause_before_commit(&req.dest, move || {
            let backups = replaced_backups(&hook_dest);
            assert_eq!(backups.len(), 1, "the old cache should be parked before the commit hook");
            let file = std::fs::OpenOptions::new().read(true).share_mode(0).open(&backups[0]).unwrap();
            *held_h.lock().unwrap() = Some(file);
            gate_h.enter_and_wait();
        });
        let downloader = RuntimeDownloader::for_engine_assets(dir.path()).unwrap();
        let req_t = req.clone();
        let sink = FlagSink { cancel: cancel.clone(), observed: observed.clone() };
        let handle = std::thread::spawn(move || downloader.download(&req_t, &sink));
        gate.wait_entered();
        cancel.store(true, Ordering::SeqCst);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !observed.load(Ordering::SeqCst) {
            assert!(std::time::Instant::now() < deadline, "the downloader never observed cancellation");
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(30));
        gate.release();
        // Keep the real Windows handle on the parked file past the old 300ms forced abort, then occupy dest.
        std::thread::sleep(Duration::from_millis(650));
        let backups = replaced_backups(&req.dest);
        assert_eq!(backups.len(), 1, "the old cache must still be parked while rollback waits");
        std::fs::write(&req.dest, OCCUPANT).unwrap();
        drop(held.lock().unwrap().take());
        std::thread::sleep(Duration::from_millis(200));
        let err = handle.join().unwrap().unwrap_err().to_string();
        let backups = replaced_backups(&req.dest);
        assert_eq!(backups.len(), 1, "the old cache stays in one named recovery copy: {err}");
        assert!(err.contains(&backups[0].to_string_lossy().to_string()), "the delayed rollback must report the retained recovery copy: {err}");
        assert_eq!(std::fs::read(&req.dest).unwrap(), OCCUPANT);
        assert_eq!(std::fs::read(&backups[0]).unwrap(), corrupt);
    }

    #[test]
    fn cancel_after_successful_commit_is_not_reported_as_cancelled() {
        let body = vec![7u8; 4096];
        let dir = tempfile::tempdir().unwrap();
        let req = request(vec![serve(body.clone())], dir.path(), &body);
        let cancel = Arc::new(AtomicBool::new(false));
        let observed = Arc::new(AtomicBool::new(false));
        let gate = HookGate::new();
        let gate_h = gate.clone();
        test_hooks::pause_after_commit(&req.dest, move || gate_h.enter_and_wait());
        let downloader = RuntimeDownloader::for_engine_assets(dir.path()).unwrap();
        let req_t = req.clone();
        let sink = FlagSink { cancel: cancel.clone(), observed: observed.clone() };
        let handle = std::thread::spawn(move || downloader.download(&req_t, &sink));
        gate.wait_entered();
        cancel.store(true, Ordering::SeqCst);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !observed.load(Ordering::SeqCst) {
            assert!(std::time::Instant::now() < deadline, "the downloader never observed cancellation");
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(450));
        gate.release();
        let res = handle.join().unwrap();
        assert!(res.is_ok(), "a committed publication must not be reported as cancelled: {res:?}");
        assert_eq!(std::fs::read(&req.dest).unwrap(), body);
        assert!(replaced_backups(&req.dest).is_empty());
        assert!(download_parts(dir.path()).is_empty());
    }

    #[test]
    fn normal_cancel_keeps_partial_and_resumes_the_transfer() {
        let body: Vec<u8> = (0..4 * 1024 * 1024).map(|i| (i % 251) as u8).collect();
        let (url, seen) = serve_ranged(body.clone(), 64 * 1024, Duration::from_millis(15));
        let dir = tempfile::tempdir().unwrap();
        let req = request(vec![url], dir.path(), &body);
        struct CancelAfterFirstBytes(Arc<AtomicBool>);
        impl Progress for CancelAfterFirstBytes {
            fn event(&self, ev: ProgressEvent) {
                if ev.done_bytes > 0 {
                    self.0.store(true, Ordering::SeqCst);
                }
            }
            fn cancelled(&self) -> bool {
                self.0.load(Ordering::SeqCst)
            }
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let downloader = RuntimeDownloader::for_engine_assets(dir.path()).unwrap();
        let res = downloader.download(&req, &CancelAfterFirstBytes(cancel));
        assert!(matches!(res, Err(Error::Cancelled)), "a cancelled transfer must report cancellation: {res:?}");
        assert!(!req.dest.exists(), "nothing is published when the transfer is cancelled");
        let parts = download_parts(dir.path());
        assert!(parts.iter().any(|p| p.to_string_lossy().ends_with(".part")), "the partial is kept for resume: {parts:?}");
        assert!(parts.iter().any(|p| p.to_string_lossy().ends_with(".part.json")), "the resume state is kept: {parts:?}");
        downloader.download(&req, &NoProgress).unwrap();
        assert_eq!(std::fs::read(&req.dest).unwrap(), body);
        let ranges = seen.lock().unwrap().clone();
        assert!(
            ranges.iter().any(|r| r.starts_with("bytes=") && !r.starts_with("bytes=0-")),
            "the retry did not resume from the saved partial: {ranges:?}"
        );
        assert!(download_parts(dir.path()).is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_atomic_publish_replaces_corrupt_cache_without_hard_links() {
        let body = vec![7u8; 4096];
        let corrupt = vec![9u8; body.len()];
        let dir = tempfile::tempdir().unwrap();
        if !test_hooks::rename_noreplace_supported(dir.path()) {
            eprintln!("filesystem does not support renameat2(RENAME_NOREPLACE); skip atomic-path success check");
            return;
        }
        let req = request(vec![serve(body.clone())], dir.path(), &body);
        std::fs::create_dir_all(req.dest.parent().unwrap()).unwrap();
        std::fs::write(&req.dest, &corrupt).unwrap();
        let res = test_hooks::with_rename_faults(dir.path(), false, true, || {
            let downloader = RuntimeDownloader::for_engine_assets(dir.path()).unwrap();
            downloader.download(&req, &NoProgress)
        });
        assert!(res.is_ok(), "publishing must use atomic rename when hard links are unavailable: {res:?}");
        assert_eq!(std::fs::read(&req.dest).unwrap(), body);
        assert!(replaced_backups(&req.dest).is_empty());
        assert!(download_parts(dir.path()).is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_hard_link_fallback_publishes_when_atomic_rename_is_unavailable() {
        let body = vec![7u8; 4096];
        let corrupt = vec![9u8; body.len()];
        let dir = tempfile::tempdir().unwrap();
        let req = request(vec![serve(body.clone())], dir.path(), &body);
        std::fs::create_dir_all(req.dest.parent().unwrap()).unwrap();
        std::fs::write(&req.dest, &corrupt).unwrap();
        let res = test_hooks::with_rename_faults(dir.path(), true, false, || {
            let downloader = RuntimeDownloader::for_engine_assets(dir.path()).unwrap();
            downloader.download(&req, &NoProgress)
        });
        assert!(res.is_ok(), "the hard-link compatibility path must still publish: {res:?}");
        assert_eq!(std::fs::read(&req.dest).unwrap(), body);
        assert!(replaced_backups(&req.dest).is_empty());
        assert!(download_parts(dir.path()).is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_changed_original_cache_identity_is_preserved_without_hard_links() {
        let body = vec![7u8; 4096];
        let corrupt = vec![9u8; body.len()];
        let (url, started, release) = serve_gated(body.clone());
        let dir = tempfile::tempdir().unwrap();
        let req = request(vec![url], dir.path(), &body);
        std::fs::create_dir_all(req.dest.parent().unwrap()).unwrap();
        std::fs::write(&req.dest, &corrupt).unwrap();
        let saved = req.dest.parent().unwrap().join("saved-old-cache.bin");
        let helper_dest = req.dest.clone();
        let helper_saved = saved.clone();
        let helper = std::thread::spawn(move || {
            started.recv_timeout(Duration::from_secs(10)).unwrap();
            std::fs::rename(&helper_dest, &helper_saved).unwrap();
            std::fs::write(&helper_dest, OCCUPANT).unwrap();
            release.send(()).unwrap();
        });
        let res = test_hooks::with_rename_faults(dir.path(), false, true, || {
            let downloader = RuntimeDownloader::for_engine_assets(dir.path()).unwrap();
            downloader.download(&req, &NoProgress)
        });
        helper.join().unwrap();
        let err = res.expect_err("a different original file at the destination must not be replaced").to_string();
        assert!(err.contains("changed"), "the identity mismatch is reported: {err}");
        assert_eq!(std::fs::read(&req.dest).unwrap(), OCCUPANT);
        assert_eq!(std::fs::read(&saved).unwrap(), corrupt);
        assert!(replaced_backups(&req.dest).is_empty());
        let parts = download_parts(dir.path());
        assert!(parts.iter().any(|p| p.to_string_lossy().ends_with(".part")), "the partial stays resumable: {parts:?}");
        assert!(parts.iter().any(|p| p.to_string_lossy().ends_with(".part.json")), "the resume state stays: {parts:?}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_target_race_keeps_competitor_and_reports_retained_backup_without_hard_links() {
        let body = vec![7u8; 4096];
        let corrupt = vec![9u8; body.len()];
        let dir = tempfile::tempdir().unwrap();
        if !test_hooks::rename_noreplace_supported(dir.path()) {
            eprintln!("filesystem does not support renameat2(RENAME_NOREPLACE); skip atomic-path race check");
            return;
        }
        let req = request(vec![serve(body.clone())], dir.path(), &body);
        std::fs::create_dir_all(req.dest.parent().unwrap()).unwrap();
        std::fs::write(&req.dest, &corrupt).unwrap();
        let gate = HookGate::new();
        let gate_h = gate.clone();
        test_hooks::pause_before_commit(&req.dest, move || gate_h.enter_and_wait());
        let err = test_hooks::with_rename_faults(dir.path(), false, true, || {
            let downloader = RuntimeDownloader::for_engine_assets(dir.path()).unwrap();
            let req_t = req.clone();
            let handle = std::thread::spawn(move || downloader.download(&req_t, &NoProgress));
            gate.wait_entered();
            std::fs::write(&req.dest, OCCUPANT).unwrap();
            gate.release();
            handle.join().unwrap().unwrap_err().to_string()
        });
        let backups = replaced_backups(&req.dest);
        assert_eq!(backups.len(), 1, "the old cache stays in one named recovery copy: {err}");
        assert!(err.contains(&backups[0].to_string_lossy().to_string()), "the retained recovery path is reported: {err}");
        assert_eq!(std::fs::read(&req.dest).unwrap(), OCCUPANT, "the competing item is untouched");
        assert_eq!(std::fs::read(&backups[0]).unwrap(), corrupt, "the previous cache bytes remain recoverable");
        let parts = download_parts(dir.path());
        assert!(parts.iter().any(|p| p.to_string_lossy().ends_with(".part")), "the partial stays resumable: {parts:?}");
        assert!(parts.iter().any(|p| p.to_string_lossy().ends_with(".part.json")), "the resume state stays: {parts:?}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_publish_fails_safely_when_both_primitives_are_unavailable() {
        let body = vec![7u8; 4096];
        let corrupt = vec![9u8; body.len()];
        let dir = tempfile::tempdir().unwrap();
        let req = request(vec![serve(body.clone())], dir.path(), &body);
        let err = test_hooks::with_rename_faults(dir.path(), true, true, || {
            let downloader = RuntimeDownloader::for_engine_assets(dir.path()).unwrap();
            downloader.download(&req, &NoProgress)
        })
        .expect_err("publication must fail when neither no-replace primitive is available")
        .to_string();
        assert!(err.contains("Could not publish"), "the publish failure is explicit: {err}");
        assert!(!req.dest.exists(), "no half or partial file is exposed at the destination");
        let parts = download_parts(dir.path());
        assert!(parts.iter().any(|p| p.to_string_lossy().ends_with(".part")), "the downloaded partial stays recoverable: {parts:?}");
        assert!(parts.iter().any(|p| p.to_string_lossy().ends_with(".part.json")), "the resume state stays recoverable: {parts:?}");

        let dir2 = tempfile::tempdir().unwrap();
        let req2 = request(vec![serve(body.clone())], dir2.path(), &body);
        std::fs::create_dir_all(req2.dest.parent().unwrap()).unwrap();
        std::fs::write(&req2.dest, &corrupt).unwrap();
        let err2 = test_hooks::with_rename_faults(dir2.path(), true, true, || {
            let downloader = RuntimeDownloader::for_engine_assets(dir2.path()).unwrap();
            downloader.download(&req2, &NoProgress)
        })
        .expect_err("parking the old cache must fail safely when neither primitive is available")
        .to_string();
        assert!(err2.contains("could not be moved aside safely"), "the old cache is left untouched: {err2}");
        assert_eq!(std::fs::read(&req2.dest).unwrap(), corrupt);
        assert!(replaced_backups(&req2.dest).is_empty());
        let parts2 = download_parts(dir2.path());
        assert!(parts2.iter().any(|p| p.to_string_lossy().ends_with(".part")), "the partial stays recoverable: {parts2:?}");
        assert!(parts2.iter().any(|p| p.to_string_lossy().ends_with(".part.json")), "the resume state stays recoverable: {parts2:?}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_cancel_and_resume_restores_old_cache_without_hard_links() {
        let body = vec![7u8; 4096];
        let corrupt = vec![9u8; body.len()];
        let dir = tempfile::tempdir().unwrap();
        if !test_hooks::rename_noreplace_supported(dir.path()) {
            eprintln!("filesystem does not support renameat2(RENAME_NOREPLACE); skip atomic-path cancel check");
            return;
        }
        let req = request(vec![serve(body.clone())], dir.path(), &body);
        std::fs::create_dir_all(req.dest.parent().unwrap()).unwrap();
        std::fs::write(&req.dest, &corrupt).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let observed = Arc::new(AtomicBool::new(false));
        let gate = HookGate::new();
        let gate_h = gate.clone();
        let cancel_h = cancel.clone();
        test_hooks::pause_before_commit(&req.dest, move || {
            cancel_h.store(true, Ordering::SeqCst);
            gate_h.enter_and_wait();
        });
        let res = test_hooks::with_rename_faults(dir.path(), false, true, || {
            let downloader = RuntimeDownloader::for_engine_assets(dir.path()).unwrap();
            let req_t = req.clone();
            let sink = FlagSink { cancel: cancel.clone(), observed: observed.clone() };
            let handle = std::thread::spawn(move || downloader.download(&req_t, &sink));
            gate.wait_entered();
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while !observed.load(Ordering::SeqCst) {
                assert!(std::time::Instant::now() < deadline, "the downloader never observed cancellation");
                std::thread::sleep(Duration::from_millis(5));
            }
            std::thread::sleep(Duration::from_millis(20));
            gate.release();
            handle.join().unwrap()
        });
        assert!(matches!(res, Err(Error::Cancelled)), "expected cancellation at the commit boundary: {res:?}");
        assert_eq!(std::fs::read(&req.dest).unwrap(), corrupt, "the old cache is restored without hard links");
        assert!(replaced_backups(&req.dest).is_empty());
        let parts = download_parts(dir.path());
        assert!(parts.iter().any(|p| p.to_string_lossy().ends_with(".part")), "the partial is kept for resume: {parts:?}");
        assert!(parts.iter().any(|p| p.to_string_lossy().ends_with(".part.json")), "the resume state is kept: {parts:?}");

        let retry = DownloadRequest { urls: vec!["http://127.0.0.1:9/never".into()], ..req.clone() };
        test_hooks::with_rename_faults(dir.path(), false, true, || {
            let downloader = RuntimeDownloader::for_engine_assets(dir.path()).unwrap();
            downloader.download(&retry, &NoProgress).unwrap();
        });
        assert_eq!(std::fs::read(&req.dest).unwrap(), body, "the kept partial is published on retry without a fetch");
        assert!(replaced_backups(&req.dest).is_empty());
        assert!(download_parts(dir.path()).is_empty());
    }
}
