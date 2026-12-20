//! Offline loopback tests for shared audio-port ownership and wildcard/IPv6 routing.
//! Only self-built loopback stand-ins are used; no real audio host or service is touched.
use plinth_engines::gateway::{
    Gateway, GatewayConfig,
};
use std::{
    fs,
    io::{Read, Write},
    net::{
        IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener as StdListener, TcpStream as StdStream,
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

const TTS: &str = "/v1/audio/speech";
const ASR: &str = "/v1/audio/transcriptions";
const WAIT: Duration = Duration::from_secs(10);
const TTS_BODY: &[u8] = br#"{"input":"shared-port-tts","model":"synthetic","voice":"none"}"#;
const ASR_BODY: &[u8] = br#"{"input":"shared-port-asr","model":"synthetic"}"#;

const PY_SHARED: &str = r##"
import os, socket, sys, time

mode, d = sys.argv[1], sys.argv[2]
port = int(sys.argv[3]) if len(sys.argv) > 3 else 0
if mode in ('exact4', 'wild4', 'offexact4'):
    s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEPORT, 1)
    s.bind(('0.0.0.0' if mode == 'wild4' else '127.0.0.1', port))
    if mode == 'offexact4':
        # SO_BINDTOIFINDEX sets the same socket field as SO_BINDTODEVICE.
        # A non-loopback index works even in a namespace containing only lo.
        s.setsockopt(socket.SOL_SOCKET, getattr(socket, 'SO_BINDTOIFINDEX', 62), 42)
else:
    s = socket.socket(socket.AF_INET6, socket.SOCK_STREAM)
    s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEPORT, 1)
    if mode == 'v6loop':
        s.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 1)
        s.bind(('::1', port))
    else:
        s.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 1 if mode == 'v6only' else 0)
        s.bind(('::', port))
s.listen(64)
port = s.getsockname()[1]
ino = os.readlink('/proc/self/fd/%d' % s.fileno()).strip('socket:[]')
with open(os.path.join(d, 'ready'), 'w') as f:
    f.write('%d %s %d\n' % (port, ino, os.getpid()))
s.settimeout(0.05)
accepted = 0
total_bytes = 0
while not os.path.exists(os.path.join(d, 'stop')):
    try:
        c, _ = s.accept()
    except socket.timeout:
        continue
    except Exception:
        break
    accepted += 1
    c.settimeout(0.5)
    data = bytearray()
    header_end = -1
    while True:
        try:
            chunk = c.recv(4096)
        except Exception:
            break
        if not chunk:
            break
        data.extend(chunk)
        p = data.find(b'\r\n\r\n')
        if p >= 0:
            header_end = p
            break
    if header_end >= 0:
        head = bytes(data[:header_end]).decode('latin1')
        lower = head.lower()
        if '\r\nauthorization:' in lower or '\r\ncookie:' in lower:
            with open(os.path.join(d, 'forbidden_header'), 'w') as f:
                f.write(head)
        lines = head.split('\r\n')
        parts = lines[0].split(' ')
        path = parts[1] if len(parts) >= 2 else '/'
        length = 0
        for line in lines[1:]:
            if ':' in line:
                k, v = line.split(':', 1)
                if k.strip().lower() == 'content-length':
                    length = int(v.strip() or '0')
        while len(data) < header_end + 4 + length:
            try:
                chunk = c.recv(4096)
            except Exception:
                break
            if not chunk:
                break
            data.extend(chunk)
        body = bytes(data[header_end + 4:header_end + 4 + length])
        with open(os.path.join(d, 'received'), 'wb') as f:
            f.write(body)
        with open(os.path.join(d, 'path'), 'w') as f:
            f.write(path)
        with open(os.path.join(d, 'log'), 'a') as f:
            f.write('%d http %d %s\n' % (accepted, len(data), path))
        reply = body
        header = ('HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: %d\r\nConnection: close\r\n\r\n' % len(reply)).encode('latin1')
        try:
            c.sendall(header + reply)
        except Exception:
            pass
        total_bytes += len(data)
    else:
        kind = 'empty' if len(data) == 0 else 'partial'
        with open(os.path.join(d, 'log'), 'a') as f:
            f.write('%d %s %d -\n' % (accepted, kind, len(data)))
        total_bytes += len(data)
    with open(os.path.join(d, 'accepted'), 'w') as f:
        f.write(str(accepted))
    with open(os.path.join(d, 'bytes'), 'w') as f:
        f.write(str(total_bytes))
    try:
        c.close()
    except Exception:
        pass
"##;

fn wait_file(path: &Path, within: Duration) -> String {
    let start = Instant::now();
    loop {
        if let Ok(s) = fs::read_to_string(path) {
            if !s.trim().is_empty() {
                return s.trim().to_string();
            }
        }
        assert!(
            start.elapsed() <= within,
            "timed out waiting for {}",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Loopback stand-in process used by the cross-platform tests.
#[test]
#[ignore = "spawned as an isolated loopback stand-in process"]
fn shared_helper() {
    let dir = PathBuf::from(std::env::var_os("HELPER_DIR").expect("HELPER_DIR"));
    let mode = std::env::var("HELPER_MODE").unwrap_or_default();
    let port: u16 = std::env::var("HELPER_PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let listener = match mode.as_str() {
        "ipv4" => StdListener::bind((Ipv4Addr::LOCALHOST, port)).unwrap(),
        "wildcard" => StdListener::bind((Ipv4Addr::UNSPECIFIED, port)).unwrap(),
        "v6loop" => StdListener::bind((Ipv6Addr::LOCALHOST, port)).unwrap(),
        other => panic!("unknown helper mode {other}"),
    };
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    fs::write(dir.join("port"), port.to_string()).unwrap();
    fs::write(dir.join("pid"), std::process::id().to_string()).unwrap();
    let mut accepted = 0u32;
    let mut total_bytes = 0usize;
    loop {
        if dir.join("stop").exists() {
            break;
        }
        match listener.accept() {
            Ok((mut stream, _)) => {
                accepted += 1;
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(Duration::from_millis(400)));
                let mut data = Vec::new();
                let mut tmp = [0u8; 4096];
                let header_end = loop {
                    match stream.read(&mut tmp) {
                        Ok(0) | Err(_) => break None,
                        Ok(n) => {
                            data.extend_from_slice(&tmp[..n]);
                            if let Some(pos) = find_subslice(&data, b"\r\n\r\n") {
                                break Some(pos);
                            }
                        }
                    }
                };
                if let Some(pos) = header_end {
                    let head = String::from_utf8_lossy(&data[..pos]).to_ascii_lowercase();
                    assert!(
                        !head.contains("\r\nauthorization:") && !head.contains("\r\ncookie:"),
                        "credentials crossed the audio proxy"
                    );
                    let path = head
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("/")
                        .to_string();
                    let mut len = 0usize;
                    for line in head.split("\r\n") {
                        if let Some((k, v)) = line.split_once(':') {
                            if k.trim() == "content-length" {
                                len = v.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                    while data.len() < pos + 4 + len {
                        match stream.read(&mut tmp) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => data.extend_from_slice(&tmp[..n]),
                        }
                    }
                    let body = data[pos + 4..(pos + 4 + len).min(data.len())].to_vec();
                    fs::write(dir.join("received"), &body).unwrap();
                    fs::write(dir.join("path"), &path).unwrap();
                    fs::write(
                        dir.join("log"),
                        format!("{} http {} {}\n", accepted, data.len(), path),
                    )
                    .unwrap();
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(header.as_bytes());
                    let _ = stream.write_all(&body);
                    let _ = stream.flush();
                    total_bytes += data.len();
                } else {
                    let kind = if data.is_empty() { "empty" } else { "partial" };
                    fs::write(
                        dir.join("log"),
                        format!("{} {} {}\n", accepted, kind, data.len()),
                    )
                    .unwrap();
                    total_bytes += data.len();
                }
                fs::write(dir.join("accepted"), accepted.to_string()).unwrap();
                fs::write(dir.join("bytes"), total_bytes.to_string()).unwrap();
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(_) => break,
        }
    }
}

struct Helper {
    child: Child,
    dir: PathBuf,
    port: u16,
    pid: u32,
}

impl Helper {
    fn start(mode: &str, port: Option<u16>) -> Self {
        let dir = tempfile::tempdir().unwrap().keep();
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "shared_helper", "--ignored", "--nocapture"])
            .env("HELPER_DIR", &dir)
            .env("HELPER_MODE", mode);
        if let Some(p) = port {
            cmd.env("HELPER_PORT", p.to_string());
        }
        cmd.stdout(Stdio::null()).stderr(Stdio::null());
        let child = cmd.spawn().unwrap();
        let text = wait_file(&dir.join("port"), WAIT);
        let port = text.trim().parse().unwrap();
        let pid = wait_file(&dir.join("pid"), WAIT).parse().unwrap();
        Self {
            child,
            dir,
            port,
            pid,
        }
    }
    fn received(&self) -> Vec<u8> {
        fs::read(self.dir.join("received")).unwrap_or_default()
    }
    fn path(&self) -> String {
        fs::read_to_string(self.dir.join("path")).unwrap_or_default()
    }
    fn log(&self) -> String {
        fs::read_to_string(self.dir.join("log")).unwrap_or_default()
    }
    fn bytes(&self) -> usize {
        fs::read_to_string(self.dir.join("bytes"))
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0)
    }
    fn stop(mut self) {
        let _ = fs::write(self.dir.join("stop"), b"");
        let status = self.child.wait().expect("wait helper");
        assert!(status.success(), "helper exit: {status}");
        let _ = fs::remove_dir_all(&self.dir);
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = fs::write(self.dir.join("stop"), b"");
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[cfg(target_os = "linux")]
struct PyHelper {
    child: Child,
    dir: PathBuf,
    port: u16,
    inode: String,
    pid: u32,
}

#[cfg(target_os = "linux")]
impl PyHelper {
    fn start(mode: &str, port: Option<u16>) -> Self {
        let dir = tempfile::tempdir().unwrap().keep();
        let mut cmd = Command::new("/usr/bin/python3");
        cmd.args(["-I", "-B", "-c", PY_SHARED, mode, dir.to_str().unwrap()]);
        if let Some(p) = port {
            cmd.arg(p.to_string());
        }
        cmd.stdout(Stdio::null()).stderr(Stdio::null());
        let child = cmd.spawn().unwrap();
        let text = wait_file(&dir.join("ready"), WAIT);
        let v: Vec<&str> = text.split_whitespace().collect();
        assert_eq!(v.len(), 3, "ready line: {text}");
        let port: u16 = v[0].parse().unwrap();
        let inode = v[1].to_string();
        let pid: u32 = v[2].parse().unwrap();
        Self {
            child,
            dir,
            port,
            inode,
            pid,
        }
    }
    fn log(&self) -> String {
        fs::read_to_string(self.dir.join("log")).unwrap_or_default()
    }
    fn bytes(&self) -> usize {
        fs::read_to_string(self.dir.join("bytes"))
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0)
    }
    fn accepted(&self) -> usize {
        fs::read_to_string(self.dir.join("accepted"))
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0)
    }
    fn received(&self) -> Vec<u8> {
        fs::read(self.dir.join("received")).unwrap_or_default()
    }
    fn stop(mut self) {
        let _ = fs::write(self.dir.join("stop"), b"");
        let status = self.child.wait().expect("wait python helper");
        assert!(status.success(), "python helper exit: {status}");
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[cfg(target_os = "linux")]
impl Drop for PyHelper {
    fn drop(&mut self) {
        let _ = fs::write(self.dir.join("stop"), b"");
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

async fn setup() -> Gateway {
    Gateway::start(GatewayConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    })
    .await
    .unwrap()
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(WAIT)
        .build()
        .unwrap()
}

async fn post(gw: &Gateway, path: &str, body: &[u8]) -> reqwest::Response {
    client()
        .post(format!("http://{}{path}", gw.addr()))
        .header("content-type", "application/json")
        .bearer_auth("discard")
        .header("cookie", "discard")
        .body(body.to_vec())
        .send()
        .await
        .unwrap()
}

fn ipv4_connect(port: u16) -> bool {
    StdStream::connect_timeout(
        &SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port),
        Duration::from_secs(1),
    )
    .is_ok()
}

#[tokio::test]
async fn wildcard_ipv4_forwards_asr_tts_and_port_owner_change_sends_zero_bytes() {
    let gw = setup().await;
    let asr = Helper::start("wildcard", None);
    let tts = Helper::start("wildcard", None);
    assert!(ipv4_connect(asr.port) && ipv4_connect(tts.port));
    gw.set_audio_hosts(Some(asr.port), Some(tts.port)).unwrap();
    let response = post(&gw, ASR, ASR_BODY).await;
    assert_eq!(response.status(), 200);
    assert_eq!(response.bytes().await.unwrap().as_ref(), ASR_BODY);
    assert_eq!(asr.received(), ASR_BODY);
    assert_eq!(asr.path(), ASR);
    let response = post(&gw, TTS, TTS_BODY).await;
    assert_eq!(response.status(), 200);
    assert_eq!(response.bytes().await.unwrap().as_ref(), TTS_BODY);
    assert_eq!(tts.received(), TTS_BODY);
    assert_eq!(tts.path(), TTS);

    // The old audio process disappears; a new process takes over the same port.
    let port = tts.port;
    let old_pid = tts.pid;
    tts.stop();
    let replacement = Helper::start("ipv4", Some(port));
    assert_ne!(old_pid, replacement.pid);
    let response = post(&gw, TTS, TTS_BODY).await;
    assert_eq!(
        response.status(),
        502,
        "old route must not forward to the replacement process"
    );
    std::thread::sleep(Duration::from_millis(120));
    assert_eq!(
        replacement.bytes(),
        0,
        "replacement received business bytes: {}",
        replacement.log()
    );
    assert!(replacement.received().is_empty());
    // ASR route is untouched by the stale TTS route.
    let response = post(&gw, ASR, ASR_BODY).await;
    assert_eq!(response.status(), 200);
    assert_eq!(response.bytes().await.unwrap().as_ref(), ASR_BODY);

    // Explicitly re-attach so the new owner is pinned and verified.
    gw.set_audio_hosts(Some(asr.port), Some(port)).unwrap();
    let response = post(&gw, TTS, TTS_BODY).await;
    assert_eq!(response.status(), 200);
    assert_eq!(response.bytes().await.unwrap().as_ref(), TTS_BODY);
    assert_eq!(replacement.received(), TTS_BODY);

    eprintln!(
        "PROBE wildcard_asr=200 wildcard_tts=200 owner_change_old_route=502 replacement_bytes=0 reattach_tts=200 old_pid={old_pid} new_pid={}",
        replacement.pid
    );
    gw.set_audio_hosts(None, None).unwrap();
    gw.shutdown().await;
    replacement.stop();
    asr.stop();
}

#[tokio::test]
async fn ipv6_loopback_only_refused_atomically_and_receives_nothing() {
    let gw = setup().await;
    let old = Helper::start("ipv4", None);
    gw.set_audio_hosts(None, Some(old.port)).unwrap();
    let v6 = Helper::start("v6loop", None);
    assert!(!ipv4_connect(v6.port));
    let err = gw
        .set_audio_hosts(Some(old.port), Some(v6.port))
        .unwrap_err()
        .to_string();
    assert!(
        err.contains(&format!(
            "cannot identify the audio listener on port {}",
            v6.port
        )),
        "{err}"
    );
    assert_eq!(post(&gw, TTS, TTS_BODY).await.status(), 200);
    assert_eq!(post(&gw, ASR, ASR_BODY).await.status(), 503);
    std::thread::sleep(Duration::from_millis(120));
    assert_eq!(v6.bytes(), 0);
    assert!(v6.log().is_empty());
    eprintln!("PROBE ::1 refused, old TTS 200, ASR 503, v6_conns=0 bytes=0");
    gw.set_audio_hosts(None, None).unwrap();
    gw.shutdown().await;
    v6.stop();
    old.stop();
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn shared_port_dual_and_v6only_routes_asr_tts_to_actual_owner_zero_bytes_to_wrong() {
    let gw = setup().await;
    let dual_asr = PyHelper::start("dual", None);
    let v6_asr = PyHelper::start("v6only", Some(dual_asr.port));
    let dual_tts = PyHelper::start("dual", None);
    let v6_tts = PyHelper::start("v6only", Some(dual_tts.port));
    assert_eq!(v6_asr.port, dual_asr.port);
    assert_eq!(v6_tts.port, dual_tts.port);
    // Ensure the IPv6-only wildcard row is the later listener row on this kernel.
    let table = fs::read_to_string("/proc/net/tcp6").unwrap();
    let rows: Vec<&str> = table
        .lines()
        .skip(1)
        .filter(|line| {
            let f: Vec<&str> = line.split_whitespace().collect();
            f.len() >= 10
                && f[3] == "0A"
                && u16::from_str_radix(f[1].rsplit_once(':').unwrap().1, 16).ok()
                    == Some(dual_tts.port)
        })
        .map(|line| line.split_whitespace().nth(9).unwrap())
        .collect();
    let dual_pos = rows.iter().position(|&i| i == dual_tts.inode);
    let v6_pos = rows.iter().position(|&i| i == v6_tts.inode);
    let v6_last = matches!((dual_pos, v6_pos), (Some(a), Some(b)) if b > a);

    gw.set_audio_hosts(Some(dual_asr.port), Some(dual_tts.port))
        .unwrap();
    // INET_DIAG proves the v6only sibling cannot receive IPv4 and the dual-stack listener is the
    // unique owner, so attach does not need an accepted-connection handshake or open any socket.
    std::thread::sleep(Duration::from_millis(120));
    for helper in [&dual_asr, &dual_tts, &v6_asr, &v6_tts] {
        assert_eq!(helper.accepted(), 0, "attach opened a probe connection");
        assert_eq!(helper.bytes(), 0, "attach sent bytes");
        assert!(helper.log().is_empty(), "unexpected attach log: {}", helper.log());
    }

    let response = post(&gw, ASR, ASR_BODY).await;
    assert_eq!(response.status(), 200);
    assert_eq!(response.bytes().await.unwrap().as_ref(), ASR_BODY);
    assert_eq!(dual_asr.received(), ASR_BODY);
    assert!(dual_asr.log().contains(ASR));
    let response = post(&gw, TTS, TTS_BODY).await;
    assert_eq!(response.status(), 200);
    assert_eq!(response.bytes().await.unwrap().as_ref(), TTS_BODY);
    assert_eq!(dual_tts.received(), TTS_BODY);
    assert!(dual_tts.log().contains(TTS));

    std::thread::sleep(Duration::from_millis(120));
    for wrong in [&v6_asr, &v6_tts] {
        assert_eq!(wrong.accepted(), 0, "IPv6-only listener accepted a connection");
        assert_eq!(wrong.bytes(), 0, "IPv6-only listener received bytes");
        assert!(wrong.log().is_empty());
    }
    eprintln!(
        "PROBE shared_port rows_dual_pos={dual_pos:?} rows_v6_pos={v6_pos:?} v6_last={v6_last} asr=200 tts=200 dual_asr_pid={} v6_asr_pid={} dual_tts_pid={} v6_tts_pid={} wrong_conns=0 wrong_bytes=0 attach_probe_bytes=0",
        dual_asr.pid, v6_asr.pid, dual_tts.pid, v6_tts.pid
    );
    gw.set_audio_hosts(None, None).unwrap();
    gw.shutdown().await;
    v6_asr.stop();
    v6_tts.stop();
    dual_asr.stop();
    dual_tts.stop();
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn shared_port_ambiguous_two_dual_listeners_refused_old_route_kept_zero_bytes() {
    let gw = setup().await;
    let old = Helper::start("ipv4", None);
    gw.set_audio_hosts(None, Some(old.port)).unwrap();
    let first = PyHelper::start("dual", None);
    let second = PyHelper::start("dual", Some(first.port));
    assert_eq!(first.port, second.port);
    let err = gw
        .set_audio_hosts(None, Some(first.port))
        .unwrap_err()
        .to_string();
    assert!(
        err.contains(&format!(
            "cannot identify the audio listener on port {}",
            first.port
        )),
        "missing base error: {err}"
    );
    assert!(
        err.to_ascii_lowercase().contains("multiple")
            || err.to_ascii_lowercase().contains("shared")
            || err.to_ascii_lowercase().contains("one owner"),
        "error is not clear about ambiguous shared listeners: {err}"
    );
    assert_eq!(post(&gw, TTS, TTS_BODY).await.status(), 200);
    assert_eq!(post(&gw, ASR, ASR_BODY).await.status(), 503);
    std::thread::sleep(Duration::from_millis(120));
    assert_eq!(first.accepted(), 0, "ambiguous listener received a probe connection");
    assert_eq!(second.accepted(), 0, "ambiguous listener received a probe connection");
    assert_eq!(first.bytes(), 0);
    assert_eq!(second.bytes(), 0);
    eprintln!("PROBE shared_ambiguous refused=true old_route=200 asr=503 first_conns=0 second_conns=0 bytes=0");
    gw.set_audio_hosts(None, None).unwrap();
    gw.shutdown().await;
    second.stop();
    first.stop();
    old.stop();
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn shared_port_single_v6only_wildcard_refused_old_route_kept_zero_connections() {
    let gw = setup().await;
    let old = Helper::start("ipv4", None);
    gw.set_audio_hosts(None, Some(old.port)).unwrap();
    let v6 = PyHelper::start("v6only", None);
    assert!(!ipv4_connect(v6.port));
    let err = gw
        .set_audio_hosts(None, Some(v6.port))
        .unwrap_err()
        .to_string();
    assert!(
        err.contains(&format!(
            "cannot identify the audio listener on port {}",
            v6.port
        )),
        "{err}"
    );
    assert_eq!(post(&gw, TTS, TTS_BODY).await.status(), 200);
    assert_eq!(post(&gw, ASR, ASR_BODY).await.status(), 503);
    std::thread::sleep(Duration::from_millis(120));
    assert_eq!(v6.accepted(), 0);
    assert_eq!(v6.bytes(), 0);
    eprintln!("PROBE shared_v6only_only refused=true old_route=200 asr=503 v6_conns=0 bytes=0");
    gw.set_audio_hosts(None, None).unwrap();
    gw.shutdown().await;
    v6.stop();
    old.stop();
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn dual_stack_single_listener_forwards_asr_tts_without_attach_probe() {
    let gw = setup().await;
    let asr = PyHelper::start("dual", None);
    let tts = PyHelper::start("dual", None);
    gw.set_audio_hosts(Some(asr.port), Some(tts.port)).unwrap();
    std::thread::sleep(Duration::from_millis(120));
    for helper in [&asr, &tts] {
        assert_eq!(helper.accepted(), 0, "attach opened a probe connection");
        assert_eq!(helper.bytes(), 0, "attach sent bytes");
        assert!(helper.log().is_empty(), "unexpected attach log: {}", helper.log());
    }
    let response = post(&gw, ASR, ASR_BODY).await;
    assert_eq!(response.status(), 200);
    assert_eq!(response.bytes().await.unwrap().as_ref(), ASR_BODY);
    assert_eq!(asr.received(), ASR_BODY);
    assert_eq!(asr.accepted(), 1);
    let response = post(&gw, TTS, TTS_BODY).await;
    assert_eq!(response.status(), 200);
    assert_eq!(response.bytes().await.unwrap().as_ref(), TTS_BODY);
    assert_eq!(tts.received(), TTS_BODY);
    assert_eq!(tts.accepted(), 1);
    eprintln!("PROBE dual_single asr=200 tts=200 attach_probe_bytes=0 exact_echo=true");
    gw.set_audio_hosts(None, None).unwrap();
    gw.shutdown().await;
    asr.stop();
    tts.stop();
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn same_thread_ipv4_with_v6_loopback_sibling_attaches_without_accept() {
    let gw = setup().await;
    // The IPv4 listener is owned by this test/gateway thread and never accepts during attach.
    let listener = StdListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let sibling = PyHelper::start("v6loop", Some(port));
    assert_eq!(sibling.port, port);
    let start = Instant::now();
    gw.set_audio_hosts(None, Some(port)).unwrap();
    let elapsed = start.elapsed();
    assert!(
        elapsed < Duration::from_millis(500),
        "same-thread attach blocked: {elapsed:?}"
    );
    // A direct inode->pid proof must not queue an empty probe connection on the listener.
    match listener.accept() {
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
        other => panic!("unexpected probe connection on same-thread listener: {other:?}"),
    }
    assert_eq!(sibling.accepted(), 0, "::1 sibling accepted a connection");
    assert_eq!(sibling.bytes(), 0);
    assert!(sibling.log().is_empty());
    eprintln!(
        "PROBE same_thread_ipv4_v6sibling attached=true elapsed_ms={} connect_probe=0 sibling_conns=0 sibling_bytes=0",
        elapsed.as_millis()
    );
    gw.set_audio_hosts(None, None).unwrap();
    gw.shutdown().await;
    sibling.stop();
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn same_thread_dual_stack_listener_attaches_without_accept() {
    let gw = setup().await;
    // A single dual-stack [::] listener owned by this thread; no concurrent accept is possible.
    let listener = StdListener::bind((Ipv6Addr::UNSPECIFIED, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let start = Instant::now();
    gw.set_audio_hosts(None, Some(port)).unwrap();
    let elapsed = start.elapsed();
    assert!(
        elapsed < Duration::from_millis(500),
        "same-thread dual-stack attach blocked: {elapsed:?}"
    );
    match listener.accept() {
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
        other => panic!("unexpected probe connection on same-thread dual-stack listener: {other:?}"),
    }
    eprintln!(
        "PROBE same_thread_dual_stack attached=true elapsed_ms={} connect_probe=0",
        elapsed.as_millis()
    );
    gw.set_audio_hosts(None, None).unwrap();
    gw.shutdown().await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn off_interface_exact_does_not_mask_the_loopback_wildcard_owner() {
    use plinth_engines::port::{prove_port_ownership, PortOwnership};

    let gw = setup().await;
    let off = PyHelper::start("offexact4", None);
    let port = off.port;
    assert!(gw.set_audio_hosts(None, Some(port)).is_err());
    let wild = PyHelper::start("wild4", Some(port));
    assert_eq!(
        prove_port_ownership(port, &[off.pid]),
        PortOwnership::Foreign { pid: Some(wild.pid) }
    );
    assert!(prove_port_ownership(port, &[wild.pid]).is_owned());
    gw.set_audio_hosts(None, Some(port)).unwrap();
    let response = post(&gw, TTS, TTS_BODY).await;
    assert_eq!(response.status(), 200);
    assert_eq!(response.bytes().await.unwrap().as_ref(), TTS_BODY);
    assert_eq!(wild.received(), TTS_BODY);
    assert_eq!(wait_file(&wild.dir.join("accepted"), WAIT), "1");
    assert_eq!(off.accepted(), 0);
    assert_eq!(off.bytes(), 0);

    // An eligible exact listener now supersedes the wildcard. The old pin must
    // reject the newly accepted connection before writing even HTTP headers.
    let replacement = PyHelper::start("exact4", Some(port));
    assert_eq!(post(&gw, TTS, TTS_BODY).await.status(), 502);
    assert_eq!(wait_file(&replacement.dir.join("bytes"), WAIT), "0");
    assert!(replacement.received().is_empty());
    gw.set_audio_hosts(None, None).unwrap();
    gw.shutdown().await;
    replacement.stop();
    wild.stop();
    off.stop();
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn exact_loopback_over_wildcard_sibling_forwards_and_wildcard_gets_zero_bytes() {
    for exact_first in [true, false] {
        let gw = setup().await;
        let (exact, wild) = if exact_first {
            let exact = PyHelper::start("exact4", None);
            let wild = PyHelper::start("wild4", Some(exact.port));
            (exact, wild)
        } else {
            let wild = PyHelper::start("wild4", None);
            let exact = PyHelper::start("exact4", Some(wild.port));
            (exact, wild)
        };
        assert_eq!(exact.port, wild.port);
        let exact_pid = exact.pid;
        let wild_pid = wild.pid;
        let port = exact.port;
        gw.set_audio_hosts(None, Some(port)).unwrap();
        std::thread::sleep(Duration::from_millis(80));
        assert_eq!(exact.accepted(), 0, "attach opened a connection to exact listener");
        assert_eq!(wild.accepted(), 0, "attach opened a connection to wildcard listener");
        let response = post(&gw, TTS, TTS_BODY).await;
        assert_eq!(response.status(), 200);
        assert_eq!(response.bytes().await.unwrap().as_ref(), TTS_BODY);
        assert_eq!(exact.received(), TTS_BODY);
        assert_eq!(wild.bytes(), 0, "wildcard received bytes: {}", wild.log());
        assert!(wild.log().is_empty(), "wildcard log: {}", wild.log());

        // The exact listener disappears while the wildcard sibling is still bound to the port.
        // The old route stays pinned to the exact pid and must send the replacement zero bytes.
        exact.stop();
        let response = post(&gw, TTS, TTS_BODY).await;
        assert_eq!(response.status(), 502, "old route forwarded to wildcard sibling");
        std::thread::sleep(Duration::from_millis(120));
        assert_eq!(wild.bytes(), 0, "wildcard received bytes: {}", wild.log());
        assert!(wild.received().is_empty());
        assert!(!wild.log().contains("http"), "HTTP reached wildcard: {}", wild.log());

        // Explicitly re-attaching now pins the effective wildcard owner.
        gw.set_audio_hosts(None, Some(port)).unwrap();
        let response = post(&gw, TTS, TTS_BODY).await;
        assert_eq!(response.status(), 200);
        assert_eq!(response.bytes().await.unwrap().as_ref(), TTS_BODY);
        assert_eq!(wild.received(), TTS_BODY);
        eprintln!(
            "PROBE exact_over_wildcard exact_first={exact_first} attach=200 exact_echo=true owner_change=502 replacement_bytes=0 reattach=200 exact_pid={exact_pid} wild_pid={wild_pid}"
        );
        gw.set_audio_hosts(None, None).unwrap();
        gw.shutdown().await;
        wild.stop();
    }
}
