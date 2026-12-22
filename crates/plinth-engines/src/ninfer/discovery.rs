//! What an existing NInfer executable says about itself.
//!
//! NInfer builds differ: an upstream build and a locally patched build can document different
//! command-line options, and the optional KV ring switches exist only in some builds (as
//! environment variables, so a `--help` does not mention them). Plinth asks the executable once
//! for `--help`, reads the option names and their small value lists, and records the answer in
//! the library build folder. The same record notes whether the executable carries the optional
//! KV ring variables. Nothing here decides from a version number or a local folder name.

use std::collections::{BTreeSet, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use crate::types::InstalledBuild;

/// The options a NInfer build has always taken when its help could not be read. They are the
/// flags earlier Plinth launches already passed, so an unknown build keeps the same command line.
const BASELINE_FLAGS: &[&str] = &[
    "--host", "--port", "--model-id", "--max-context", "--kv-capacity", "--kv-dtype",
    "--host-kv-mib", "--cuda-graph-allowance-mib", "--prefill-chunk", "--spec", "--draft-tokens",
    "--mtp-attention-window", "--default-max-tokens", "--default-reasoning-effort",
    "--max-concurrency", "--max-shared-prefixes", "--presence-penalty", "--temperature",
    "--top-p", "--top-k", "--derive-session-keys", "--context-cache-policy",
    "--auto-long-anchors", "--long-anchor-spacing", "--default-thinking-budget", "--vision",
    "--vision-residency", "--no-cuda-graph",
];

const DEFAULT_KV_DTYPES: &[&str] = &["bf16", "int8", "fp8", "rk8v4", "rk4v4", "rk4v4-e8", "rk2v4-e8", "nvfp4", "k8v4"];
const DEFAULT_VISION_RESIDENCY: &[&str] = &["resident", "overlay", "cpu"];
const DEFAULT_SPEC_KINDS: &[&str] = &["mtp", "dflash", "dflash2"];
const DEFAULT_REASONING_EFFORTS: &[&str] = &["none", "minimal", "low", "medium", "high", "xhigh", "max"];
const DEFAULT_CACHE_POLICIES: &[&str] = &["default", "rolling"];

/// What one NInfer build documents, plus the optional KV ring switches found in its binary.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    /// `true` when `--help` actually answered. An unprobed record keeps the baseline fallback.
    #[serde(default)]
    pub probed: bool,
    /// Long option names in the option column of `--help`.
    #[serde(default)]
    pub flags: BTreeSet<String>,
    /// Values documented for `--kv-dtype`.
    #[serde(default)]
    pub kv_dtypes: Vec<String>,
    /// Values documented for `--vision-residency`.
    #[serde(default)]
    pub vision_residency: Vec<String>,
    /// Values documented for `--spec`.
    #[serde(default)]
    pub spec_kinds: Vec<String>,
    /// Values documented for `--default-reasoning-effort`.
    #[serde(default)]
    pub reasoning_efforts: Vec<String>,
    /// Values documented for `--context-cache-policy`.
    #[serde(default)]
    pub context_cache_policies: Vec<String>,
    /// The executable carries `NINFER_KV_WINDOW` and `NINFER_KV_RETRIEVE`: the optional
    /// KV ring cache (environment switches, not native command-line options).
    #[serde(default)]
    pub kvmem_ring: bool,
    /// The executable carries the optional host-pageable / host-backed reuse switches.
    #[serde(default)]
    pub host_pageable: bool,
    #[serde(default)]
    pub host_backed_reuse: bool,
    #[serde(default)]
    pub ternary_fast: bool,
}

impl Capabilities {
    /// Does the build document `flag`? Before a help probe, only flags earlier launches passed
    /// are assumed present; newer options stay off until the build answers.
    pub fn has(&self, flag: &str) -> bool {
        if self.probed {
            self.flags.contains(flag)
        } else {
            BASELINE_FLAGS.contains(&flag)
        }
    }

    pub fn kv_dtype_options(&self) -> Vec<String> {
        if self.kv_dtypes.is_empty() {
            DEFAULT_KV_DTYPES.iter().map(|s| s.to_string()).collect()
        } else {
            self.kv_dtypes.clone()
        }
    }

    pub fn vision_residency_options(&self) -> Vec<String> {
        if self.vision_residency.is_empty() {
            DEFAULT_VISION_RESIDENCY.iter().map(|s| s.to_string()).collect()
        } else {
            self.vision_residency.clone()
        }
    }

    pub fn spec_kind_options(&self) -> Vec<String> {
        if self.spec_kinds.is_empty() {
            DEFAULT_SPEC_KINDS.iter().map(|s| s.to_string()).collect()
        } else {
            self.spec_kinds.clone()
        }
    }

    pub fn reasoning_effort_options(&self) -> Vec<String> {
        if self.reasoning_efforts.is_empty() {
            DEFAULT_REASONING_EFFORTS.iter().map(|s| s.to_string()).collect()
        } else {
            self.reasoning_efforts.clone()
        }
    }

    pub fn cache_policy_options(&self) -> Vec<String> {
        if self.context_cache_policies.is_empty() {
            DEFAULT_CACHE_POLICIES.iter().map(|s| s.to_string()).collect()
        } else {
            self.context_cache_policies.clone()
        }
    }
}

/// Reads the long option names and small value lists out of a NInfer `--help` text.
///
/// Option lines start in the two-space column and are separated from their description by two
/// or more spaces; wrapped description lines are indented much further and never begin an option.
pub fn parse_help(text: &str) -> Capabilities {
    parse_help_for(text, cfg!(windows))
}

fn parse_help_for(text: &str, windows: bool) -> Capabilities {
    let lines: Vec<&str> = text.lines().collect();
    let mut caps = Capabilities::default();
    let mut descriptions: HashMap<String, String> = HashMap::new();
    let mut current: Option<Vec<String>> = None;

    for line in &lines {
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        if indent == 2 && trimmed.starts_with('-') {
            // Option column: everything before the first run of two or more spaces.
            let body = &line[2..];
            let end = body.find("  ").unwrap_or(body.len());
            let option_part = &body[..end];
            let desc_part = body[end..].trim();
            let mut names = Vec::new();
            for token in option_part.split_whitespace() {
                let token = token.trim_matches(|c| c == ',' || c == '|');
                if token.starts_with("--") && token.len() > 2 && token[2..].chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-') {
                    caps.flags.insert(token.to_string());
                    names.push(token.to_string());
                }
            }
            if !names.is_empty() {
                for name in &names {
                    descriptions.entry(name.clone()).or_default().push_str(desc_part);
                }
                current = Some(names);
            } else {
                current = None;
            }
        } else if indent >= 10 && !trimmed.is_empty() {
            if let Some(names) = &current {
                for name in names {
                    if let Some(desc) = descriptions.get_mut(name) {
                        if !desc.is_empty() && !desc.ends_with(' ') {
                            desc.push(' ');
                        }
                        desc.push_str(trimmed);
                    }
                }
            }
        } else if trimmed.is_empty() {
            current = None;
        }
    }

    let probed = !caps.flags.is_empty();
    if windows {
        // NInfer's Windows help still lists Linux-only switches (for example `--devices`).
        // Do not advertise them to device binding, the parameter catalogue or the copied command.
        caps.flags.retain(|flag| !descriptions.get(flag).is_some_and(|desc| desc.contains("(Linux)")));
    }
    caps.probed = probed;

    if let Some(values) = parse_option_words(lines.iter().copied(), "--vision-residency", '|') {
        caps.vision_residency = values;
    }
    if let Some(values) = parse_option_words(lines.iter().copied(), "--spec", '|') {
        caps.spec_kinds = values;
    }
    if let Some(values) = parse_option_words(lines.iter().copied(), "--context-cache-policy", '|') {
        caps.context_cache_policies = values;
    }
    if let Some(desc) = descriptions.get("--kv-dtype") {
        if let Some(idx) = desc.find("KV storage:") {
            let rest = &desc[idx + "KV storage:".len()..];
            caps.kv_dtypes = parse_word_list(rest);
        }
    }
    if let Some(desc) = descriptions.get("--default-reasoning-effort") {
        let head = desc.split(" for requests").next().unwrap_or(desc);
        let values = parse_word_list(head);
        if !values.is_empty() {
            caps.reasoning_efforts = values;
        }
    }
    caps
}

fn parse_option_words<'a>(lines: impl Iterator<Item = &'a str>, flag: &str, separator: char) -> Option<Vec<String>> {
    for line in lines {
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        if indent != 2 || !trimmed.starts_with(flag) {
            continue;
        }
        let after = trimmed[flag.len()..].trim_start();
        let word = after.split_whitespace().next()?.trim_matches(',');
        if word.contains(separator) {
            let values: Vec<String> = word
                .split(separator)
                .map(|s| s.trim().trim_end_matches('.').to_string())
                .filter(|s| !s.is_empty())
                .collect();
            if values.len() > 1 {
                return Some(values);
            }
        }
    }
    None
}

fn parse_word_list(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for piece in text.split([',', '|']) {
        let mut piece = piece.trim();
        if piece.contains(" or ") {
            for side in piece.split(" or ") {
                push_word(&mut out, side);
            }
            continue;
        }
        if let Some(idx) = piece.find(" (") {
            piece = &piece[..idx];
        }
        push_word(&mut out, piece);
    }
    out
}

fn push_word(out: &mut Vec<String>, text: &str) {
    let word = text.split_whitespace().next().unwrap_or("").trim();
    let word = word.trim_matches(|c: char| c == '(' || c == ')' || c == '.' || c == ';');
    if word.is_empty() {
        return;
    }
    if word.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') && !out.iter().any(|x| x == word) {
        out.push(word.to_string());
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct ProbeFile {
    exe: PathBuf,
    bytes: u64,
    modified_ns: u64,
    capabilities: Capabilities,
}

type Key = (PathBuf, u64, Option<SystemTime>);

fn modified_ns(meta: &std::fs::Metadata) -> u64 {
    meta.modified().ok().and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos().min(u128::from(u64::MAX)) as u64)
}

fn cache_path(root: &Path, exe: &Path) -> PathBuf {
    let name: String = exe.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let name: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' }).collect();
    // v2 is the platform-aware capability format: Windows drops flags the help marks Linux-only.
    root.join(format!("plinth-ninfer-help-v2-{name}.json"))
}

fn cache() -> &'static Mutex<HashMap<Key, Capabilities>> {
    static C: OnceLock<Mutex<HashMap<Key, Capabilities>>> = OnceLock::new();
    C.get_or_init(Default::default)
}

/// Reads a previously recorded capability answer. Never runs the executable.
pub fn known_for_build(build: &InstalledBuild) -> Option<Capabilities> {
    let exe = &build.server_exe;
    let meta = std::fs::metadata(exe).ok()?;
    let key: Key = (exe.clone(), meta.len(), meta.modified().ok());
    if let Some(v) = cache().lock().unwrap().get(&key) {
        return Some(v.clone());
    }
    let text = std::fs::read_to_string(cache_path(&build.root, exe)).ok()?;
    let a: ProbeFile = serde_json::from_str(&text).ok()?;
    if a.exe != *exe || a.bytes != meta.len() || a.modified_ns != modified_ns(&meta) {
        return None;
    }
    cache().lock().unwrap().insert(key, a.capabilities.clone());
    Some(a.capabilities)
}

/// What Plinth knows about `build`. `probe = false` reads only the recorded answer (a preview
/// runs no engine program); `probe = true` runs `<exe> --help` once and records the answer.
pub fn discover_for_build(build: &InstalledBuild, probe: bool) -> Capabilities {
    if let Some(caps) = known_for_build(build) {
        return caps;
    }
    if !probe {
        return Capabilities::default();
    }
    let exe = &build.server_exe;
    let Ok(meta) = std::fs::metadata(exe) else { return Capabilities::default() };
    let Some(text) = ask_help(exe) else { return Capabilities::default() };
    let mut caps = parse_help(&text);
    if caps.probed {
        caps.kvmem_ring = file_contains_all(exe, &["NINFER_KV_WINDOW", "NINFER_KV_RETRIEVE"]);
        caps.host_pageable = file_contains_all(exe, &["NINFER_HOST_PAGEABLE"]);
        caps.host_backed_reuse = file_contains_all(exe, &["NINFER_KV_REUSE_HOSTBACKED"]);
        caps.ternary_fast = file_contains_all(exe, &["NINFER_TERNARY_PTQ1_FAST"]);
        let rec = ProbeFile { exe: exe.clone(), bytes: meta.len(), modified_ns: modified_ns(&meta), capabilities: caps.clone() };
        if let Ok(text) = serde_json::to_string(&rec) {
            let _ = std::fs::write(cache_path(&build.root, exe), text);
        }
        cache().lock().unwrap().insert((exe.clone(), meta.len(), meta.modified().ok()), caps.clone());
    }
    caps
}

const PROBE_STREAM_LIMIT: usize = 1024 * 1024;

fn drain_probe_stream<R: std::io::Read + Send + 'static>(stream: R, is_stdout: bool, tx: std::sync::mpsc::Sender<(bool, Vec<u8>)>) {
    std::thread::spawn(move || {
        let mut reader = stream;
        let mut sent = 0usize;
        let mut buf = [0u8; 16 * 1024];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    // Keep draining after the memory cap so a noisy child cannot block on a
                    // full pipe. At most PROBE_STREAM_LIMIT bytes per stream enter the channel.
                    if sent < PROBE_STREAM_LIMIT {
                        let count = n.min(PROBE_STREAM_LIMIT - sent);
                        if tx.send((is_stdout, buf[..count].to_vec())).is_err() {
                            break;
                        }
                        sent += count;
                    }
                }
            }
        }
    });
}

fn stop_probe_tree(child: &mut std::process::Child) {
    #[cfg(windows)]
    {
        let mut taskkill = std::process::Command::new("taskkill");
        taskkill.args(["/PID", &child.id().to_string(), "/T", "/F"])
            .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        use std::os::windows::process::CommandExt;
        taskkill.creation_flags(0x0800_0000);
        let _ = taskkill.status();
    }
    #[cfg(unix)]
    {
        // run_probe puts the child in a new process group, so a timeout also closes pipes
        // inherited by descendants instead of leaving reader threads stuck on EOF.
        let _ = std::process::Command::new("kill").args(["-KILL", &format!("-{}", child.id())]).status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn run_probe(cmd: &mut std::process::Command, timeout: Duration) -> Option<String> {
    use std::sync::mpsc::RecvTimeoutError;
    use std::time::Instant;

    cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().ok()?;
    let (tx, rx) = std::sync::mpsc::channel();
    if let Some(out) = child.stdout.take() {
        drain_probe_stream(out, true, tx.clone());
    }
    if let Some(err) = child.stderr.take() {
        drain_probe_stream(err, false, tx.clone());
    }
    drop(tx);
    let start = Instant::now();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let mut lengths = [0usize; 2];
    let mut collect = |stdout: bool, bytes: Vec<u8>| {
        let index = usize::from(!stdout);
        let target = if stdout { &mut out } else { &mut err };
        let remaining = PROBE_STREAM_LIMIT.saturating_sub(target.len());
        target.extend_from_slice(&bytes[..bytes.len().min(remaining)]);
        lengths[index] += bytes.len();
    };
    let status = loop {
        while let Ok((stdout, bytes)) = rx.try_recv() {
            collect(stdout, bytes);
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if start.elapsed() < timeout => match rx.recv_timeout(Duration::from_millis(20)) {
                Ok((stdout, bytes)) => collect(stdout, bytes),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => std::thread::sleep(Duration::from_millis(5)),
            },
            Ok(None) | Err(_) => {
                stop_probe_tree(&mut child);
                return None;
            }
        }
    };
    // A child may exit while a descendant still owns either pipe. Collect a short final
    // grace period only; never join the readers and wait for an EOF that may never arrive.
    let grace = Instant::now();
    loop {
        if grace.elapsed() >= Duration::from_millis(100) {
            break;
        }
        match rx.recv_timeout(Duration::from_millis(10)) {
            Ok((stdout, bytes)) => collect(stdout, bytes),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    if !status.success() || lengths.iter().any(|n| *n > PROBE_STREAM_LIMIT) {
        return None;
    }
    out.extend_from_slice(&err);
    let text = String::from_utf8_lossy(&out).into_owned();
    (!text.trim().is_empty()).then_some(text)
}

fn ask_help(exe: &Path) -> Option<String> {
    plinth_runtime::dialogs::no_system_error_dialogs();
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("--help");
    if !cfg!(windows) {
        if let Some(dir) = exe.parent() {
            let mut dirs = vec![dir.to_path_buf()];
            if let Some(have) = std::env::var_os("LD_LIBRARY_PATH") {
                dirs.extend(std::env::split_paths(&have));
            }
            if let Ok(v) = std::env::join_paths(dirs) {
                cmd.env("LD_LIBRARY_PATH", v);
            }
        }
    }
    if let Some(dir) = exe.parent() {
        cmd.current_dir(dir);
    }
    run_probe(&mut cmd, Duration::from_secs(30))
}

#[cfg(test)]
pub(crate) fn remember_for_test(build: &InstalledBuild, caps: &Capabilities) {
    let path = cache_path(&build.root, &build.server_exe);
    let meta = std::fs::metadata(&build.server_exe).unwrap();
    let record = ProbeFile {
        exe: build.server_exe.clone(),
        bytes: meta.len(),
        modified_ns: modified_ns(&meta),
        capabilities: caps.clone(),
    };
    std::fs::write(&path, serde_json::to_vec_pretty(&record).unwrap()).unwrap();
}

/// Scans an executable in chunks for every byte substring in `needles`.
fn file_contains_all(path: &Path, needles: &[&str]) -> bool {
    let Ok(mut file) = std::fs::File::open(path) else { return false };
    let mut found = vec![false; needles.len()];
    let max_len = needles.iter().map(|n| n.len()).max().unwrap_or(0);
    let mut buf = vec![0u8; 8 * 1024 * 1024];
    let mut carry: Vec<u8> = Vec::new();
    loop {
        let Ok(n) = file.read(&mut buf) else { return false };
        if n == 0 {
            break;
        }
        let mut chunk = Vec::with_capacity(carry.len() + n);
        chunk.extend_from_slice(&carry);
        chunk.extend_from_slice(&buf[..n]);
        for (i, needle) in needles.iter().enumerate() {
            if !found[i] && chunk.windows(needle.len()).any(|w| w == needle.as_bytes()) {
                found[i] = true;
            }
        }
        if found.iter().all(|v| *v) {
            return true;
        }
        let keep = max_len.saturating_sub(1).min(chunk.len());
        carry = chunk[chunk.len() - keep..].to_vec();
    }
    found.iter().all(|v| *v)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "usage: ninfer-serve <model.ninfer> [options]\n\nKV CACHE\n  --kv-dtype T                  KV storage: bf16 (default), int8, fp8, rk8v4,\n                                rk4v4, rk4v4-e8, rk2v4-e8, nvfp4 or k8v4\n\nCONTEXT CACHE\n  --context-cache-policy default|rolling\n                                rolling: extends one conversation\n\nVISION\n  --vision                      accept images\n  --vision-residency resident|overlay|cpu\n                                overlay keeps the tower in host memory\n\nSAMPLING\n  --default-reasoning-effort E  none, minimal, low, medium, high, xhigh or max\n                                for requests that set no effort\n";

    #[test]
    fn help_parser_reads_flags_and_value_lists() {
        let caps = parse_help(SAMPLE);
        assert!(caps.probed);
        assert!(caps.has("--vision"));
        assert!(caps.has("--context-cache-policy"));
        assert!(!caps.has("--disk-kv-path"));
        assert_eq!(caps.kv_dtype_options(), ["bf16", "int8", "fp8", "rk8v4", "rk4v4", "rk4v4-e8", "rk2v4-e8", "nvfp4", "k8v4"]);
        assert_eq!(caps.vision_residency_options(), ["resident", "overlay", "cpu"]);
        assert_eq!(caps.cache_policy_options(), ["default", "rolling"]);
        assert_eq!(caps.reasoning_effort_options(), ["none", "minimal", "low", "medium", "high", "xhigh", "max"]);
    }

    #[test]
    fn windows_help_does_not_advertise_linux_only_device_list() {
        let help = concat!(
            "usage: ninfer-serve <model.ninfer> [options]\n\n",
            "  --device N                    CUDA device index (default 0)\n",
            "  --devices A,B,...             one pipeline stage per listed device, 2..8\n",
            "                                (Linux); excludes --device\n",
        );
        let unix = parse_help_for(help, false);
        assert!(unix.probed);
        assert!(unix.has("--device"));
        assert!(unix.has("--devices"));

        let windows = parse_help_for(help, true);
        assert!(windows.probed);
        assert!(windows.has("--device"));
        assert!(!windows.has("--devices"));
    }

    #[test]
    fn unprobed_capabilities_keep_the_baseline_flags() {
        let caps = Capabilities::default();
        assert!(caps.has("--max-context"));
        assert!(caps.has("--host-kv-mib"));
        assert!(!caps.has("--disk-kv-path"));
        assert!(!caps.kvmem_ring);
    }

    fn helper_command(mode: &str) -> std::process::Command {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command.args(["--exact", "ninfer::discovery::tests::probe_helper", "--nocapture", "--test-threads=1"]);
        command.env("PLINTH_NINFER_PROBE_HELPER", mode);
        command
    }

    /// Child mode for process-level probe tests. The parent test runner never sets the variable.
    #[test]
    fn probe_helper() {
        let Ok(mode) = std::env::var("PLINTH_NINFER_PROBE_HELPER") else { return };
        match mode.as_str() {
            "noisy" => {
                println!("  --vision\n  --device N\n  --devices LIST");
                for _ in 0..4096 {
                    eprintln!("noise: {}", "x".repeat(60));
                }
            }
            "delayed-eof" => {
                println!("  --vision\n  --device N");
                let _child = helper_command("hold").spawn().unwrap(); // inherits both pipes; dropping does not kill it
            }
            "hold" => std::thread::sleep(Duration::from_secs(8)),
            "timeout" => std::thread::sleep(Duration::from_secs(30)),
            "fail" => {
                println!("  --vision");
                std::process::exit(1);
            }
            _ => {}
        }
    }

    #[test]
    fn noisy_stderr_is_drained_concurrently_without_blocking_stdout() {
        let start = std::time::Instant::now();
        let text = run_probe(&mut helper_command("noisy"), Duration::from_secs(15)).expect("the noisy probe should finish");
        assert!(text.contains("--vision"));
        assert!(start.elapsed() < Duration::from_secs(15));
    }

    #[test]
    fn delayed_pipe_eof_does_not_hold_the_probe_past_process_exit() {
        let start = std::time::Instant::now();
        let text = run_probe(&mut helper_command("delayed-eof"), Duration::from_secs(15)).expect("stdout help was already produced");
        assert!(text.contains("--vision"));
        assert!(start.elapsed() < Duration::from_secs(5), "a descendant kept the pipes open: {:?}", start.elapsed());
    }

    #[test]
    fn deadline_and_failed_status_do_not_return_successful_help() {
        let start = std::time::Instant::now();
        assert!(run_probe(&mut helper_command("timeout"), Duration::from_millis(200)).is_none());
        assert!(start.elapsed() < Duration::from_secs(10));
        assert!(run_probe(&mut helper_command("fail"), Duration::from_secs(5)).is_none());
    }

    #[test]
    fn failed_probe_does_not_write_a_capabilities_cache() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("ninfer-serve.exe");
        std::fs::write(&exe, b"not an executable").unwrap();
        let build = crate::types::InstalledBuild {
            build: crate::types::BuildRef { engine: crate::types::EngineId::Ninfer, version: "local".into(), backend: crate::types::Backend::Cuda13 },
            root: dir.path().to_path_buf(),
            bin_dir: dir.path().to_path_buf(),
            server_exe: exe.clone(),
            mode: crate::types::InstallMode::Referenced,
            commit: None,
            components: std::collections::BTreeMap::new(),
        };
        let caps = discover_for_build(&build, true);
        assert!(!caps.probed);
        assert!(known_for_build(&build).is_none());
        assert!(!cache_path(&build.root, &exe).exists());
    }
}