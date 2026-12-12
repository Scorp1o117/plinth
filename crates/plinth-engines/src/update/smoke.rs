//! The short start-up test a new build passes before it becomes the active one.
//!
//! * Always: `llama-server --version` must run and name the expected build.
//! * With a tiny model (a small GGUF in the library): start the server on a free loopback port with
//!   a 512-token context, wait for `/health` to say 200, send one chat request of eight tokens, stop.
//! * Without a model: start the server alone and wait until it answers HTTP. This proves the
//!   program and every DLL it needs load, not that a model runs.
//!
//! Output goes to `stdout.log` / `stderr.log` in the folder the caller gives. The server is always
//! stopped before this returns.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use plinth_core::msg::{Code, Coded};
use plinth_runtime::library::{folder_files, import_sidecar};
use serde::{Deserialize, Serialize};

use crate::library::Library;
use crate::llama_cpp::builds::{parse_version, read_version};
use crate::supervisor::free_port;
use crate::types::Backend;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SmokeKind {
    /// A tiny model was loaded and answered one request.
    Model,
    /// No model was available: version check and a server start-up only.
    VersionAndHealth,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SmokeStep {
    pub name: String,
    pub ok: bool,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SmokeReport {
    pub passed: bool,
    pub kind: SmokeKind,
    /// The first line `--version` printed that carries the build.
    pub version_line: Option<String>,
    pub model: Option<String>,
    pub steps: Vec<SmokeStep>,
    /// One plain sentence saying why it failed. `None` when it passed.
    pub failure: Option<String>,
    /// The same failure as a message code with parameters, for the UI.
    #[serde(default)]
    pub failure_code: Option<Coded>,
    pub elapsed_ms: u64,
    pub log_dir: PathBuf,
}

pub struct SmokeOptions<'a> {
    pub exe: &'a Path,
    /// The build number the program must report, for example `b12977`.
    pub expect_version: Option<&'a str>,
    pub backend: Backend,
    pub model: Option<&'a Path>,
    pub log_dir: &'a Path,
    /// Upper limit for the server to become ready.
    pub ready_timeout: Duration,
    /// Told about each step as it finishes, before [`run`] returns: a found build's test can show the steps while they happen.
    pub on_step: Option<&'a dyn Fn(&SmokeStep)>,
}

struct Kill(Option<Child>);

impl Kill {
    fn child(&mut self) -> &mut Child {
        self.0.as_mut().expect("child")
    }
}

impl Drop for Kill {
    fn drop(&mut self) {
        if let Some(mut c) = self.0.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

fn tail(path: &Path, lines: usize) -> String {
    let text = std::fs::read(path).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    let all: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

fn dechunk(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < body.len() {
        let Some(nl) = body[i..].windows(2).position(|w| w == b"\r\n") else { break };
        let size = usize::from_str_radix(String::from_utf8_lossy(&body[i..i + nl]).split(';').next().unwrap_or("").trim(), 16).unwrap_or(0);
        i += nl + 2;
        if size == 0 || i + size > body.len() {
            if size > 0 {
                out.extend_from_slice(&body[i..]);
            }
            break;
        }
        out.extend_from_slice(&body[i..i + size]);
        i += size + 2;
    }
    out
}

/// One HTTP/1.1 request to 127.0.0.1; returns the status and body.
fn http(port: u16, method: &str, path: &str, body: Option<&str>, timeout: Duration) -> std::io::Result<(u16, String)> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(2))?;
    s.set_read_timeout(Some(timeout))?;
    s.set_write_timeout(Some(Duration::from_secs(5)))?;
    let b = body.unwrap_or("");
    write!(s, "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{b}", b.len())?;
    let mut raw = Vec::new();
    let _ = s.read_to_end(&mut raw);
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").ok_or_else(|| std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "no HTTP answer"))?;
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let status: u16 = head.split_whitespace().nth(1).and_then(|c| c.parse().ok()).ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "no HTTP status"))?;
    let rest = &raw[split + 4..];
    let bytes = if head.to_ascii_lowercase().contains("transfer-encoding: chunked") { dechunk(rest) } else { rest.to_vec() };
    Ok((status, String::from_utf8_lossy(&bytes).into_owned()))
}

/// Records a step and lets the caller's watcher see it at once (the report is only returned when the test is over).
fn push_step(o: &SmokeOptions<'_>, rep: &mut SmokeReport, step: SmokeStep) {
    if let Some(f) = o.on_step {
        f(&step);
    }
    rep.steps.push(step);
}

pub fn run(o: &SmokeOptions<'_>) -> SmokeReport {
    let t0 = Instant::now();
    let _ = std::fs::create_dir_all(o.log_dir);
    let kind = if o.model.is_some() { SmokeKind::Model } else { SmokeKind::VersionAndHealth };
    let mut rep = SmokeReport {
        passed: false,
        kind,
        version_line: None,
        model: o.model.and_then(|m| m.file_name()).map(|n| n.to_string_lossy().into_owned()),
        steps: vec![],
        failure: None,
        failure_code: None,
        elapsed_ms: 0,
        log_dir: o.log_dir.to_path_buf(),
    };
    let fail = |mut rep: SmokeReport, step: &str, detail: String, plain: String, coded: Coded| {
        push_step(o, &mut rep, SmokeStep { name: step.into(), ok: false, detail });
        rep.failure = Some(plain);
        rep.failure_code = Some(coded);
        rep.elapsed_ms = t0.elapsed().as_millis() as u64;
        rep
    };

    // 1. --version
    if !o.exe.is_file() {
        return fail(rep, "version", format!("{} is missing", o.exe.display()), "The new build has no llama-server.".into(), Coded::new(Code::SmokeNoServer));
    }
    match read_version(o.exe) {
        None => {
            return fail(
                rep,
                "version",
                "`llama-server --version` did not print a build number".into(),
                "The new llama-server would not run (it printed no version). A file it needs may be missing or blocked by security software.".into(),
                Coded::new(Code::SmokeNoVersion),
            )
        }
        Some((ver, commit)) => {
            rep.version_line = Some(format!("{ver}{}", commit.map(|c| format!(" (commit {c})")).unwrap_or_default()));
            if let Some(want) = o.expect_version {
                if ver != want {
                    return fail(rep, "version", format!("reports {ver}, expected {want}"), format!("The downloaded program says it is {ver}, not the {want} that was announced, so it was not used."), Coded::new(Code::SmokeWrongVersion).with("found", ver.clone()).with("expected", want.to_string()));
                }
            }
            push_step(o, &mut rep, SmokeStep { name: "version".into(), ok: true, detail: format!("reports {ver}") });
        }
    }

    // 2. start the server
    let port = match free_port() {
        Ok(p) => p,
        Err(e) => return fail(rep, "start", e.to_string(), "No free network port was available on this PC for the test.".into(), Coded::new(Code::SmokeNoPort)),
    };
    let (out_log, err_log) = (o.log_dir.join("stdout.log"), o.log_dir.join("stderr.log"));
    let open = |p: &Path| std::fs::File::create(p);
    let (Ok(out_f), Ok(err_f)) = (open(&out_log), open(&err_log)) else {
        return fail(rep, "start", "cannot create the log files".into(), "The test could not write its log files.".into(), Coded::new(Code::SmokeLogFiles));
    };
    let mut args: Vec<String> = vec!["--host".into(), "127.0.0.1".into(), "--port".into(), port.to_string(), "--no-webui".into()];
    if let Some(m) = o.model {
        args.extend(["-m".into(), m.to_string_lossy().into_owned(), "-c".into(), "512".into(), "-np".into(), "1".into(), "--alias".into(), "plinth-smoke".into()]);
        args.extend(["-ngl".into(), if o.backend == Backend::Cpu { "0".into() } else { "99".into() }]);
    }
    let mut cmd = Command::new(o.exe);
    plinth_runtime::dialogs::no_system_error_dialogs();
    cmd.args(&args).current_dir(std::env::temp_dir()).stdin(Stdio::null()).stdout(out_f).stderr(err_f);
    if !cfg!(windows) {
        if let Some(dir) = o.exe.parent() {
            let mut dirs = vec![dir.to_path_buf()];
            if let Some(have) = std::env::var_os("LD_LIBRARY_PATH") {
                dirs.extend(std::env::split_paths(&have));
            }
            if let Ok(v) = std::env::join_paths(dirs) {
                cmd.env("LD_LIBRARY_PATH", v);
            }
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return fail(rep, "start", e.to_string(), format!("The new llama-server could not be started: {e}."), Coded::new(Code::SmokeSpawnFailed).with("detail", e.to_string())),
    };
    let mut guard = Kill(Some(child));

    // 3. wait until it answers
    let deadline = Instant::now() + o.ready_timeout;
    let ready = loop {
        if let Ok(Some(status)) = guard.child().try_wait() {
            let log = tail(&err_log, 8);
            let code = status.code().map_or("unknown".to_string(), |c| c.to_string());
            drop(guard);
            return fail(
                rep,
                "ready",
                format!("exited with code {code}\n{log}"),
                format!("The new llama-server stopped by itself while starting (exit code {code}). Last log lines: {}", one_line(&log)),
                Coded::new(Code::SmokeExited).with("code", code.clone()).with("log", one_line(&log)),
            );
        }
        match http(port, "GET", "/health", None, Duration::from_secs(3)) {
            // with a model: 200 means loaded. 503 means still loading.
            Ok((200, _)) => break Ok(()),
            // without a model the server runs in router mode and answers every path; any answer proves it is up
            Ok((code, _)) if o.model.is_none() && code < 500 => break Ok(()),
            _ => {}
        }
        if Instant::now() >= deadline {
            break Err(());
        }
        std::thread::sleep(Duration::from_millis(250));
    };
    if ready.is_err() {
        let log = tail(&err_log, 8);
        drop(guard);
        return fail(
            rep,
            "ready",
            format!("no answer within {} s\n{log}", o.ready_timeout.as_secs()),
            format!("The new llama-server did not become ready within {} seconds. Last log lines: {}", o.ready_timeout.as_secs(), one_line(&log)),
            Coded::new(Code::SmokeNotReady).with("seconds", o.ready_timeout.as_secs()).with("log", one_line(&log)),
        );
    }
    push_step(o, &mut rep, SmokeStep {
        name: "ready".into(),
        ok: true,
        detail: if o.model.is_some() { "model loaded, /health answered 200".into() } else { "the server started and answered HTTP".into() },
    });

    // 4. one short chat request with a model
    if o.model.is_some() {
        let body = r#"{"model":"plinth-smoke","messages":[{"role":"user","content":"Say hello."}],"max_tokens":8,"temperature":0,"stream":false}"#;
        match http(port, "POST", "/v1/chat/completions", Some(body), o.ready_timeout.max(Duration::from_secs(60))) {
            Ok((200, b)) if b.contains("\"choices\"") => push_step(o, &mut rep, SmokeStep { name: "chat".into(), ok: true, detail: "answered a chat request".into() }),
            Ok((code, b)) => {
                let log = tail(&err_log, 6);
                drop(guard);
                return fail(
                    rep,
                    "chat",
                    format!("HTTP {code}: {}\n{log}", b.chars().take(300).collect::<String>()),
                    format!("The new llama-server loaded the model but answered a chat request with an error (HTTP {code})."),
                    Coded::new(Code::SmokeChatHttp).with("status", code),
                );
            }
            Err(e) => {
                let log = tail(&err_log, 6);
                drop(guard);
                return fail(rep, "chat", format!("{e}\n{log}"), "The new llama-server loaded the model but did not answer a chat request.".into(), Coded::new(Code::SmokeChatSilent));
            }
        }
    }
    drop(guard);
    rep.passed = true;
    rep.elapsed_ms = t0.elapsed().as_millis() as u64;
    rep
}

fn one_line(s: &str) -> String {
    let t: Vec<&str> = s.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    if t.is_empty() { "(none)".into() } else { t.join(" | ") }
}

/// Prefer a small complete model for unattended tests. Explicit choices still go
/// straight to llama.cpp. Vocabulary-only exports can have full model metadata but
/// no weight data. Tensor names are architecture-specific, and a split's first
/// shard need not contain its embeddings.
///
/// Only the header of each file is read (the metadata and the tensor directory), never tensor data, so a
/// model of many gigabytes costs the same as a small one.
fn sample_size(path: &Path, max: u64) -> Option<u64> {
    let name = path.file_name()?.to_str()?;
    if !name.to_ascii_lowercase().ends_with(".gguf") { return None; }
    // A projector is published under these names (`mmproj`, `mm-proj`, `mm_proj`, `projector`): the same rule
    // the repository listing and the launch pairing read (`plinth_core::projector`, the strong form, which
    // needs no check of the file itself). The header alone cannot tell: a classic llava projector says
    // `general.architecture = llava` with no `general.type`, which is not a family Plinth may rule out.
    if plinth_core::projector::is_named_mmproj(name) { return None; }
    if plinth_core::shard::parse_shard_name(name).is_some_and(|s| s.index != 1 || s.renamed) { return None; }
    let model = crate::types::ModelFiles::from_gguf(path).ok()?;
    let facts = &model.facts;
    if model.total_bytes > max || facts.tensor_count < 2 || facts.data_bytes == 0
        || matches!(facts.architecture.as_deref(), Some("clip" | "mmproj"))
        || facts.general_type.as_deref().is_some_and(|v| v != "model")
        || facts.split_count.is_some_and(|count| count != model.shards.len() as u64)
        || facts.split_no.is_some_and(|no| no != 0) { return None; }
    let mut matrix = false;
    for (i, shard) in model.shards.iter().enumerate() {
        let part = crate::gguf::read_facts(shard).ok()?;
        if part.split_no.is_some_and(|no| no != i as u64)
            || part.split_count.is_some_and(|count| count != model.shards.len() as u64)
            || (part.architecture.is_some() && facts.architecture.is_some() && part.architecture != facts.architecture) {
            return None;
        }
        let table = crate::gguf::read_tensor_table(shard).ok()?;
        for t in table.tensors {
            if t.offset >= part.data_bytes || t.dims.contains(&0) { return None; }
            // The bytes the tensor's own shape and type ask for have to be inside the data section: a file whose
            // last tensor is cut short is not a model the test can load. A type this reader does not know cannot be
            // checked, so the file is left out of the automatic choice (an explicit choice still goes to llama.cpp).
            let (_, block, bytes) = plinth_hub::gguf::ggml_type_info(t.ggml_type)?;
            let elements = t.dims.iter().try_fold(1u64, |n, d| n.checked_mul(*d))?;
            if t.offset.checked_add(elements.div_ceil(block).checked_mul(bytes)?)? > part.data_bytes { return None; }
            matrix |= t.dims.len() >= 2 && !t.name.starts_with("tokenizer.") && !t.name.starts_with("vocab.");
        }
    }
    matrix.then_some(model.total_bytes)
}

/// Imported models are checked at their actual source. Only headers are read.
pub fn find_tiny_model(lib: &Library, max_bytes: u64) -> Option<PathBuf> {
    fn walk(dir: &Path, depth: u32, max: u64, best: &mut Option<(u64, PathBuf)>) {
        // The files this folder lists, wherever their bytes are kept: a link in the folder itself, or the source file
        // an import from another volume referenced in place.
        for f in folder_files(dir) {
            if f.size <= 1024 || f.size > max {
                continue;
            }
            if best.as_ref().is_some_and(|(size, _)| *size <= f.size) { continue; }
            if let Some(size) = sample_size(&f.absolute, max) {
                if best.as_ref().is_none_or(|(l, _)| size < *l) {
                    *best = Some((size, f.absolute));
                }
            }
        }
        // A folder with an import sidecar is one model folder: the list above is all of it, wherever its files are.
        if import_sidecar(dir).is_some() || depth == 0 {
            return;
        }
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || !e.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            walk(&e.path(), depth - 1, max, best);
        }
    }
    let mut best = None;
    walk(&lib.root().join("models"), 6, max_bytes, &mut best);
    best.map(|(_, p)| p)
}

/// `true` when `text` looks like `llama-server --version` output of the build `tag`.
pub fn banner_is(text: &str, tag: &str) -> bool {
    parse_version(text).is_some_and(|(v, _)| v == tag)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dechunk_decodes() {
        assert_eq!(dechunk(b"4\r\nWiki\r\n5\r\npedia\r\n0\r\n\r\n"), b"Wikipedia");
        assert_eq!(dechunk(b"0\r\n\r\n"), b"");
    }

    #[test]
    fn skips_vocab_and_accepts_a_complete_split_without_a_named_embedding() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        let vocab = d.join("ordinary.gguf");
        std::fs::write(&vocab, Builder::new().str("general.architecture","glm").str_array("tokenizer.ggml.tokens", &["a","b"]).data(1800).build()).unwrap();
        assert_eq!(sample_size(&vocab, 10000),None);
        let first = d.join("a-00001-of-00002.gguf");
        let second = d.join("a-00002-of-00002.gguf");
        let part = |i| Builder::new().u32("split.count",2).u32("split.no",i).tensor("unlisted.matrix").data(1500).build();
        std::fs::write(&first,part(0)).unwrap();
        assert_eq!(sample_size(&first,10000),None);
        std::fs::write(&second,part(1)).unwrap();
        assert!(sample_size(&first,10000).is_some());
        assert_eq!(sample_size(&first,2500),None);
        assert_eq!(sample_size(&second,10000),None);
        std::fs::write(&second,part(0)).unwrap();
        assert_eq!(sample_size(&first,10000),None);
        std::fs::write(d.join("real-vocab.gguf"), sample(3000)).unwrap();
        assert_eq!(sample_size(&d.join("real-vocab.gguf"),10000),Some(3000));
    }

    use crate::gguf::testutil::Builder;
    fn sample(size: usize) -> Vec<u8> {
        let mut bytes = Builder::new().str("general.architecture","other").tensor("a.weight").tensor_at("b.weight",64).build();
        bytes.resize(size,0);
        bytes
    }

    /// A projector as the classic llava conversion writes it: `general.architecture = llava`, no `general.type`, and
    /// two 2-D vision matrices. Nothing in the header says "projector"; only the name it is published under does.
    fn projector(size: usize) -> Vec<u8> {
        let mut bytes = Builder::new()
            .str("general.architecture", "llava")
            .tensor_typed("v.patch_embd.weight", &[8, 4], 0, 0)
            .tensor_typed("v.blk.0.attn_q.weight", &[8, 8], 0, 128)
            .build();
        bytes.resize(size, 0);
        bytes
    }

    /// The weights of a vision model: an architecture of its own, a vision key in its header, and real matrices.
    fn vision_model(size: usize) -> Vec<u8> {
        let mut bytes = Builder::new()
            .str("general.architecture", "qwen3vl")
            .u32("qwen3vl.vision.block_count", 24)
            .tensor_typed("blk.0.attn_q.weight", &[8, 8], 0, 0)
            .tensor_typed("token_embd.weight", &[8, 8], 0, 256)
            .build();
        bytes.resize(size, 0);
        bytes
    }

    /// One part of a two-part split: a real GGUF with its split keys and one weight matrix.
    fn split_part(no: u32, data: usize) -> Vec<u8> {
        Builder::new().u32("split.count", 2).u32("split.no", no).tensor_typed("unlisted.matrix", &[8, 8], 0, 0).data(data).build()
    }

    /// A projector is never the sample, and no architecture is ruled out for being one.
    #[test]
    fn a_projector_is_never_the_sample_and_no_family_is_ruled_out() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path();
        let bytes = projector(2000);
        // the names a projector is published under (`plinth_core::projector`, the strong form)
        for name in ["mmproj-llava-f16.gguf", "mm_proj-model.gguf", "mm-proj-f16.gguf", "model-mmproj.gguf", "llava-projector.gguf", "MMPROJ-F16.GGUF"] {
            let p = d.join(name);
            std::fs::write(&p, &bytes).unwrap();
            assert_eq!(sample_size(&p, 100_000), None, "{name}");
        }
        // the header's own word is enough, whatever the file is called
        for (name, arch) in [("tower.gguf", "clip"), ("tower2.gguf", "mmproj")] {
            let p = d.join(name);
            let b = Builder::new().str("general.architecture", arch).tensor_typed("v.patch_embd.weight", &[8, 4], 0, 0).tensor_typed("v.blk.0.attn_q.weight", &[8, 8], 0, 128).data(2000).build();
            std::fs::write(&p, b).unwrap();
            assert_eq!(sample_size(&p, 100_000), None, "{name}");
        }
        // `general.type` says it too
        let typed = d.join("typed.gguf");
        std::fs::write(&typed, Builder::new().str("general.architecture", "llava").str("general.type", "projector").tensor_typed("v.patch_embd.weight", &[8, 4], 0, 0).tensor_typed("v.blk.0.attn_q.weight", &[8, 8], 0, 128).data(2000).build()).unwrap();
        assert_eq!(sample_size(&typed, 100_000), None);
        // the same header under a name that says nothing is still a candidate: Plinth rules out the published
        // projector names and what the header itself declares, never an architecture
        let plain = d.join("llava-f16.gguf");
        std::fs::write(&plain, &bytes).unwrap();
        assert!(sample_size(&plain, 100_000).is_some(), "a family is not ruled out");
        // and the weights of a vision model are a model, however they declare their vision
        let vision = d.join("qwen3vl-Q4_K_M.gguf");
        std::fs::write(&vision, vision_model(2000)).unwrap();
        assert!(sample_size(&vision, 100_000).is_some());
    }

    /// A file whose last tensor is cut short is not a model the test can load, and a type the reader cannot size is
    /// not one it can vouch for either.
    #[test]
    fn a_file_whose_last_tensor_is_cut_short_is_not_the_sample() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("m.gguf");
        // a.weight is 8*8 F32 = 256 bytes at 0, b.weight the same at 256: together 512 bytes of a 600 byte data section
        let whole = Builder::new().str("general.architecture", "other").tensor_typed("a.weight", &[8, 8], 0, 0).tensor_typed("b.weight", &[8, 8], 0, 256).data(600).build();
        std::fs::write(&p, &whole).unwrap();
        assert!(sample_size(&p, 100_000).is_some());
        // the same file with the data section cut inside the last tensor (its offset is still inside the data)
        let mut cut = whole.clone();
        cut.truncate(cut.len() - 300);
        std::fs::write(&p, &cut).unwrap();
        assert_eq!(sample_size(&p, 100_000), None);
        // an offset past the end of the data was already refused
        let mut past = whole.clone();
        past.truncate(past.len() - 500);
        std::fs::write(&p, &past).unwrap();
        assert_eq!(sample_size(&p, 100_000), None);
        // a ggml type this reader does not know cannot be checked, so the file is left out of the automatic choice
        let odd = Builder::new().str("general.architecture", "other").tensor_typed("a.weight", &[8, 8], 0, 0).tensor_typed("b.weight", &[8, 8], 99, 256).data(600).build();
        std::fs::write(&p, odd).unwrap();
        assert_eq!(sample_size(&p, 100_000), None);
    }

    /// A split is the sample only when every part is there and every part is whole.
    #[test]
    fn a_split_is_the_sample_only_when_every_part_is_there_and_whole() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path();
        let first = d.join("m-00001-of-00002.gguf");
        let second = d.join("m-00002-of-00002.gguf");
        std::fs::write(&first, split_part(0, 400)).unwrap();
        assert_eq!(sample_size(&first, 100_000), None, "the second part is not in the folder");
        // the second part is there, but its own tensor is cut short (it needs 256 bytes of a 100 byte data section)
        std::fs::write(&second, split_part(1, 100)).unwrap();
        assert_eq!(sample_size(&first, 100_000), None, "the second part is cut short");
        // whole: the normal control
        std::fs::write(&second, split_part(1, 400)).unwrap();
        assert!(sample_size(&first, 100_000).is_some());
        // and the second part alone is never the sample
        assert_eq!(sample_size(&second, 100_000), None);
    }

    /// A vocabulary-only export: the metadata of a whole model, tokenizer tensors and data, no weight matrix.
    #[test]
    fn a_vocabulary_only_export_is_not_the_sample() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("vocab.gguf");
        let b = Builder::new()
            .str("general.architecture", "glm")
            .u32("glm.block_count", 40)
            .str_array("tokenizer.ggml.tokens", &["a", "b"])
            .tensor_typed("tokenizer.ggml.tokens", &[2], 0, 0)
            .tensor_typed("tokenizer.ggml.scores", &[2], 0, 8)
            .data(2000)
            .build();
        std::fs::write(&p, b).unwrap();
        assert_eq!(sample_size(&p, 100_000), None);
    }

    #[test]
    fn finds_the_smallest_plain_gguf() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path());
        let d = lib.root().join("models").join("a").join("b");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("big.gguf"), sample(5000)).unwrap();
        std::fs::write(d.join("small.gguf"), sample(3000)).unwrap();
        // both smaller than `small.gguf`, both real GGUF files, and neither is a model the test can load: a first
        // part whose second part is not in the folder, and a projector
        std::fs::write(d.join("tiny-00001-of-00002.gguf"), split_part(0, 2000)).unwrap();
        std::fs::write(d.join("mmproj-x.gguf"), projector(2000)).unwrap();
        std::fs::write(d.join("notes.txt"), vec![0u8; 2000]).unwrap();
        assert_eq!(find_tiny_model(&lib, 10_000).unwrap().file_name().unwrap(), "small.gguf");
        assert!(find_tiny_model(&lib, 2500).is_none());
        assert!(find_tiny_model(&Library::new(t.path().join("nope")), 10_000).is_none());
    }

    /// A model imported from another volume: no weight file in the folder at all, the manifest and the import sidecar
    /// in it, and the weights in the folder the user keeps them in. The start-up test must pick that model, at the path
    /// its bytes are at, and fall back to what is left in the library when the source is gone (issue #10).
    #[test]
    fn finds_a_model_imported_from_another_volume_where_it_stays() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        // a model of the library's own folder, larger than the imported one
        let own = lib.root().join("models").join("own").join("repo").join("main");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::write(own.join("kept-Q8_0.gguf"), sample(6000)).unwrap();
        // the imported one, its bytes on the "other volume"
        let source = t.path().join("elsewhere").join("keep");
        std::fs::create_dir_all(&source).unwrap();
        let weights = source.join("imported-Q4_K_M.gguf");
        std::fs::write(&weights, sample(3000)).unwrap();
        let dir = lib.root().join("models").join("local").join("keep").join("imported");
        std::fs::create_dir_all(&dir).unwrap();
        let sidecar = plinth_runtime::library::ImportSidecar {
            schema: 1,
            source_folder: source.clone(),
            imported_unix: 0,
            referenced: vec![plinth_runtime::library::ReferencedFile {
                path: "imported-Q4_K_M.gguf".into(),
                absolute: weights.clone(),
                size: 3000,
                sha256: "0".repeat(64),
            }],
        };
        std::fs::write(dir.join(plinth_runtime::library::IMPORT_SIDECAR), serde_json::to_vec_pretty(&sidecar).unwrap()).unwrap();
        // nothing links the weights into the folder
        assert!(!dir.join("imported-Q4_K_M.gguf").exists());

        // the smallest model the library lists is the imported one, at the path its bytes are at
        assert_eq!(find_tiny_model(&lib, 10_000_000), Some(weights.clone()));

        // a source that is gone is not offered: the model left in the library answers, and nothing unreadable
        std::fs::remove_file(&weights).unwrap();
        assert_eq!(find_tiny_model(&lib, 10_000_000), Some(own.join("kept-Q8_0.gguf")));
    }

    #[test]
    fn banner_matching() {
        assert!(banner_is("version: 1.1.0 (build 12971, commit abc)", "b12971"));
        assert!(!banner_is("version: 1.1.0 (build 12971, commit abc)", "b12977"));
    }
}
