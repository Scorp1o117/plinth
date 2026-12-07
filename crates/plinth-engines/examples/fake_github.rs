//! A local fake of the parts of GitHub that engine updates read, for proofs that drive the desktop app (and for trying the
//! CLI by hand). Not part of the product. The same release shapes `tests/update.rs` serves, as a program.
//!
//! ```text
//! cargo build -p plinth-engines --examples
//! target\debug\examples\fake_github.exe 18190            # prints the base address, serves until killed
//! set PLINTH_TEST_GITHUB=http://127.0.0.1:18190          # debug builds of the desktop app only
//! ```
//!
//! Every release zip holds `fake_llama_server.exe` (built next to this example) as `llama-server.exe` and a `fake.txt` that
//! says how it behaves (`mode=ok|crash|noversion|bad_chat|model_crash`, see that example). A zip is a few MB at most.
//!
//! * `GET /repos/ggml-org/llama.cpp/releases/latest` is the stable-release pointer (`v9.9.9`, "Nightly build: bNNN");
//!   `.../releases/tags/bNNN` lists that build's Windows CPU zip with its SHA-256 `digest`.
//! * PolyStrata (`v0.2.20-poly.11`) and Basalt (`v0.7.1`) answer `releases/latest` with a zip of `fake_engine.exe` (built next to
//!   this example) and its SHA-256 `digest`, so the desktop can update them. Strata answers bare metadata (no checksum: check-only).
//! * `GET /dl/<file>` serves a zip.
//! * Control, for a proof: `GET /__ctl?publish=<build>:<mode>` (also makes it the latest), `?latest=<build>`,
//!   `?corrupt=1|0` (damaged download bytes), `?no_digest=1|0` (leave the checksum out of the asset list);
//!   `GET /__ctl` alone answers the counters as JSON (`dl_hits`, `dl_bytes`, `api_hits`, `latest`, builds).

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use sha2::{Digest, Sha256};

#[derive(Default)]
struct St {
    api_hits: usize,
    dl_hits: usize,
    dl_bytes: u64,
    latest: u32,
    corrupt: bool,
    no_digest: bool,
    zips: BTreeMap<u32, (String, Vec<u8>)>,
    /// PolyStrata and Basalt releases: (repo, tag, asset name, bytes). Real zips around `fake_engine.exe`, with an API digest.
    others: Vec<(String, String, String, Vec<u8>)>,
}

fn sha(b: &[u8]) -> String {
    hex::encode(Sha256::digest(b))
}

fn asset_name(build: u32) -> String {
    format!("llama-b{build}-bin-win-cpu-x64.zip")
}

fn fake_zip(build: u32, mode: &str) -> Vec<u8> {
    let exe_path = std::env::current_exe().unwrap().parent().unwrap().join("fake_llama_server.exe");
    let exe = std::fs::read(&exe_path).unwrap_or_else(|e| panic!("{}: {e}. Run `cargo build -p plinth-engines --examples` first.", exe_path.display()));
    let mut buf = Vec::new();
    {
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
        let o = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        w.start_file("llama-server.exe", o).unwrap();
        w.write_all(&exe).unwrap();
        w.start_file("fake.txt", o).unwrap();
        w.write_all(format!("build={build}\nmode={mode}\n").as_bytes()).unwrap();
        w.finish().unwrap();
    }
    buf
}

fn engine_exe() -> Vec<u8> {
    let p = std::env::current_exe().unwrap().parent().unwrap().join("fake_engine.exe");
    std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}. Run `cargo build -p plinth-engines --examples` first.", p.display()))
}

fn zip_of(files: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut buf = Vec::new();
    {
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
        let o = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for (n, b) in files {
            w.start_file(n.as_str(), o).unwrap();
            w.write_all(b).unwrap();
        }
        w.finish().unwrap();
    }
    buf
}

fn other_releases() -> Vec<(String, String, String, Vec<u8>)> {
    let poly_name = "strata-poly-windows-x64-e46c569f00000000.zip".to_string();
    let poly = zip_of(&[
        ("strata-poly.exe".into(), engine_exe()),
        ("strata-vision.exe".into(), engine_exe()),
        ("BUILD.json".into(), br#"{"version": "0.1.66", "cuda": "13.0", "src": "e46c569f00000000"}"#.to_vec()),
        ("version.txt".into(), b"0.1.66+e46c569f".to_vec()),
    ]);
    let top = "basalt-v0.7.1-windows-x64";
    let basalt = zip_of(&[
        (format!("{top}/bin/basalt.exe"), engine_exe()),
        (format!("{top}/bin/version.txt"), b"v0.7.1".to_vec()),
        (format!("{top}/serve/__init__.py"), b"".to_vec()),
        (format!("{top}/tools/model_file.py"), b"MAGIC = b\"BASALTMF\"\nVERSION = 2\n".to_vec()),
    ]);
    vec![
        ("simplexai-labs/PolyStrata".into(), "v0.2.20-poly.11".into(), poly_name, poly),
        ("jesdga95/basalt".into(), "v0.7.1".into(), format!("{top}.zip"), basalt),
    ]
}

fn repo_release(base: &str, repo: &str, tag: &str, asset: &str, size: u64) -> String {
    serde_json::json!({
        "tag_name": tag, "name": tag, "html_url": format!("https://github.com/{repo}/releases/tag/{tag}"),
        "published_at": "2026-12-05T10:00:00Z", "prerelease": false, "body": format!("Release {tag} of {repo}."),
        "assets": [{"name": asset, "size": size, "browser_download_url": format!("{base}/dl/{asset}")}]
    })
    .to_string()
}

fn release_json(base: &str, st: &St, path: &str) -> Option<String> {
    if path.contains("/Niko1221/Strata/releases/latest") {
        return Some(repo_release(base, "Niko1221/Strata", "v0.2.27", "strata-q4-lite-0.2.27-windows-x86_64-cuda-cuda13.tar.gz", 123_456_789));
    }
    for repo in ["simplexai-labs/PolyStrata", "jesdga95/basalt"] {
        if path.contains(&format!("/{repo}/releases/")) {
            let items: Vec<_> = st.others.iter().filter(|o| o.0 == repo).collect();
            let tag = items.first()?.1.clone();
            if let Some(asked) = path.split("/releases/tags/").nth(1) {
                if asked != tag {
                    return None;
                }
            }
            let assets: Vec<_> = items
                .iter()
                .map(|(_, _, n, b)| serde_json::json!({ "name": n, "size": b.len(), "digest": if st.no_digest { serde_json::Value::Null } else { format!("sha256:{}", sha(b)).into() }, "browser_download_url": format!("{base}/dl/{n}") }))
                .collect();
            return Some(serde_json::json!({ "tag_name": tag, "name": tag, "html_url": format!("https://github.com/{repo}/releases/tag/{tag}"), "published_at": "2026-12-05T10:00:00Z", "prerelease": false, "body": "Release notes.", "assets": assets }).to_string());
        }
    }
    if path.ends_with("/releases/latest") {
        return Some(
            serde_json::json!({
                "tag_name": "v9.9.9", "name": "v9.9.9", "html_url": "https://github.com/ggml-org/llama.cpp/releases/tag/v9.9.9",
                "published_at": "2026-12-04T08:21:49Z", "prerelease": false,
                "body": format!("Big release.\n\n**Nightly build:** [b{0}](https://github.com/ggml-org/llama.cpp/releases/tag/b{0})\n", st.latest),
                "assets": [{"name": "nightly-tag.txt", "size": 7, "browser_download_url": format!("{base}/dl/nightly-tag.txt")}]
            })
            .to_string(),
        );
    }
    let tag = path.rsplit('/').next()?;
    let build: u32 = tag.strip_prefix('b')?.parse().ok()?;
    let (_, zip) = st.zips.get(&build)?;
    let name = asset_name(build);
    Some(
        serde_json::json!({
            "tag_name": tag, "name": tag, "html_url": format!("https://github.com/ggml-org/llama.cpp/releases/tag/{tag}"),
            "published_at": "2026-12-05T00:00:00Z", "prerelease": true, "body": "",
            "assets": [{"name": name, "size": zip.len(), "digest": if st.no_digest { serde_json::Value::Null } else { format!("sha256:{}", sha(zip)).into() },
                        "browser_download_url": format!("{base}/dl/{name}")}]
        })
        .to_string(),
    )
}

fn query(path: &str, key: &str) -> Option<String> {
    path.split_once('?')?.1.split('&').find_map(|kv| kv.strip_prefix(&format!("{key}=")).map(str::to_string))
}

fn main() {
    let port: u16 = std::env::args().nth(1).and_then(|p| p.parse().ok()).unwrap_or(0);
    let l = TcpListener::bind(("127.0.0.1", port)).unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let st = Arc::new(Mutex::new(St { latest: 200, ..Default::default() }));
    st.lock().unwrap().zips.insert(200, ("ok".into(), fake_zip(200, "ok")));
    st.lock().unwrap().others = other_releases();
    println!("fake github listening on {base}");
    let _ = std::io::stdout().flush();
    for s in l.incoming() {
        let Ok(mut s) = s else { continue };
        let (st, base) = (st.clone(), base.clone());
        std::thread::spawn(move || {
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut first = String::new();
            if r.read_line(&mut first).unwrap_or(0) == 0 {
                return;
            }
            let mut inm = None;
            loop {
                let mut h = String::new();
                if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                    break;
                }
                if let Some(v) = h.to_ascii_lowercase().strip_prefix("if-none-match:") {
                    inm = Some(v.trim().to_string());
                }
            }
            let is_get = first.starts_with("GET");
            let path = first.split_whitespace().nth(1).unwrap_or("/").to_string();
            let mut st = st.lock().unwrap();
            let (code, headers, body): (&str, String, Vec<u8>) = if path.starts_with("/__ctl") {
                if let Some(p) = query(&path, "publish") {
                    if let Some((b, mode)) = p.split_once(':') {
                        if let Ok(b) = b.parse::<u32>() {
                            st.zips.insert(b, (mode.to_string(), fake_zip(b, mode)));
                            st.latest = b;
                        }
                    }
                }
                if let Some(b) = query(&path, "latest").and_then(|v| v.parse().ok()) {
                    st.latest = b;
                }
                if let Some(v) = query(&path, "corrupt") {
                    st.corrupt = v == "1";
                }
                if let Some(v) = query(&path, "no_digest") {
                    st.no_digest = v == "1";
                }
                let builds: BTreeMap<String, String> = st.zips.iter().map(|(b, (m, z))| (format!("b{b}"), format!("{m}, {} bytes", z.len()))).collect();
                let j = serde_json::json!({"api_hits": st.api_hits, "dl_hits": st.dl_hits, "dl_bytes": st.dl_bytes, "latest": st.latest, "corrupt": st.corrupt, "no_digest": st.no_digest, "builds": builds});
                ("200 OK", "content-type: application/json\r\n".into(), j.to_string().into_bytes())
            } else if let Some(file) = path.strip_prefix("/dl/").map(str::to_string).or_else(|| path.contains("/releases/download/").then(|| path.rsplit('/').next().unwrap_or("").to_string())) {
                let found = st.zips.iter().find(|(b, _)| asset_name(**b) == file).map(|(_, (_, z))| z.clone()).or_else(|| st.others.iter().find(|o| o.2 == file).map(|o| o.3.clone()));
                match found {
                    Some(mut z) => {
                        if is_get {
                            st.dl_hits += 1;
                            if st.corrupt {
                                let m = z.len() / 2;
                                z[m] ^= 0xFF;
                            }
                            st.dl_bytes += z.len() as u64;
                        }
                        ("200 OK", String::new(), z)
                    }
                    None => ("404 Not Found", String::new(), vec![]),
                }
            } else {
                st.api_hits += 1;
                match release_json(&base, &st, &path) {
                    Some(j) => {
                        let etag = format!("\"{}\"", sha(j.as_bytes()));
                        if inm.as_deref() == Some(etag.as_str()) {
                            ("304 Not Modified", format!("etag: {etag}\r\n"), vec![])
                        } else {
                            ("200 OK", format!("etag: {etag}\r\ncontent-type: application/json\r\n"), j.into_bytes())
                        }
                    }
                    None => ("404 Not Found", String::new(), br#"{"message":"Not Found"}"#.to_vec()),
                }
            };
            drop(st);
            let _ = write!(s, "HTTP/1.1 {code}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            if is_get {
                let _ = s.write_all(&body);
            }
        });
    }
}
