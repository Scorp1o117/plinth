//! Diagnostics: redaction of tokens, keys and the user name, the diagnostics zip, and the hardware summary used by the
//! feedback page. Nothing leaves the PC; the zip is written next to the settings and the user decides what to do with it.

use super::{hw, state::App};
use plinth_core::msg::Code;
use regex::Regex;
use serde_json::{json, Value};
use std::{io::{Read, Seek, SeekFrom, Write}, path::{Path, PathBuf}, sync::{Arc, OnceLock, RwLock}, time::SystemTime};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

fn rules() -> &'static Vec<(Regex, &'static str)> {
    static R: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    R.get_or_init(|| {
        let r = |p: &str, to: &'static str| (Regex::new(p).expect("redaction pattern"), to);
        vec![
            r(r"\bhf_[A-Za-z0-9]{16,}", "<hf-token>"),
            r(r"\b(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,})", "<github-token>"),
            r(r"\bsk-[A-Za-z0-9_\-]{16,}", "<api-key>"),
            r(r"(?i)\b(bearer\s+)[A-Za-z0-9._~+/=\-]{12,}", "${1}<redacted>"),
            // key: value / key=value / "key": "value" for secret-looking keys
            r(
                r#"(?i)((?:"|\b)(?:authorization|api[_-]?key|apikey|token|hf_token|access_token|refresh_token|client_secret|secret|password|passwd)"?\s*[:=]\s*)("[^"]*"|'[^']*'|[^\s,;}\]"']+)"#,
                r#"${1}"<redacted>""#,
            ),
            // user:password@host and token@host in URLs
            r(r"(?i)\b([a-z][a-z0-9+.\-]*://)[^/\s@:]+:[^/\s@]+@", "${1}<redacted>@"),
            r(r"(?i)\b([a-z][a-z0-9+.\-]*://)[A-Za-z0-9_\-]{20,}@", "${1}<redacted>@"),
            // C:\Users\<name>\..., C:/Users/<name>/..., and the JSON-escaped C:\\Users\\<name>
            r(r#"(?i)([A-Za-z]:(?:\\\\|\\|/)Users(?:\\\\|\\|/))[^\\/\s"'<>|:*?]+"#, "${1}<user>"),
            r(r"[A-Za-z0-9._%+\-]+@[A-Za-z0-9.\-]+\.[A-Za-z]{2,}", "<email>"),
        ]
    })
}

/// Secret values this run has seen: the Hugging Face token, the remote keys, the GitHub sign-in token. Removed from every text by value,
/// whatever shape they have (a pattern cannot know a key that is just random characters). Values stay listed after they change, so
/// an old key in an old log line is still removed.
static KNOWN_SECRETS: RwLock<Vec<String>> = RwLock::new(Vec::new());

/// Shortest value that counts as a secret (a shorter one would blank ordinary words).
const MIN_SECRET_LEN: usize = 8;

/// Remember one secret value for redaction.
pub fn track_secret(v: &str) {
    let v = v.trim();
    if v.chars().count() < MIN_SECRET_LEN {
        return;
    }
    let mut g = KNOWN_SECRETS.write().unwrap_or_else(|p| p.into_inner());
    if !g.iter().any(|k| k == v) {
        g.push(v.to_string());
    }
}

/// Remember every secret of these settings. Called whenever the settings are loaded or published.
pub fn track_secrets(s: &plinth_runtime::Settings) {
    for v in [&s.hf_token, &s.modelscope_token, &s.remote.access_key, &s.remote.management_key].into_iter().flatten() {
        track_secret(v);
    }
}

/// Every configured secret value in the text becomes `<secret>`.
fn remove_known_secrets(text: &str) -> String {
    let g = KNOWN_SECRETS.read().unwrap_or_else(|p| p.into_inner());
    let mut s = text.to_string();
    // longest first, so a key that contains another one is removed whole
    let mut all: Vec<&String> = g.iter().collect();
    all.sort_by_key(|k| std::cmp::Reverse(k.len()));
    for k in all {
        if s.contains(k.as_str()) {
            s = s.replace(k.as_str(), "<secret>");
        }
    }
    s
}

/// The user's home and data folders, longest first: the profile and the folders under it, in every spelling the text may use.
/// On Windows those are `USERPROFILE` and its app-data folders; on Linux `HOME` and the `XDG_*` folders (the last two are
/// unset on Windows, so the same list serves both). The home spelling also catches a user name written on its own.
fn local_paths() -> &'static Vec<(Regex, &'static str)> {
    static P: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    P.get_or_init(|| {
        let mut v: Vec<(String, &'static str)> = Vec::new();
        for (var, to) in [("USERPROFILE", "<home>"), ("HOME", "<home>"), ("LOCALAPPDATA", "<local-appdata>"), ("APPDATA", "<appdata>"), ("XDG_CONFIG_HOME", "<config>"), ("XDG_DATA_HOME", "<data>"), ("TEMP", "<temp>"), ("TMP", "<temp>")] {
            let Ok(p) = std::env::var(var) else { continue };
            let p = p.trim().trim_end_matches(['\\', '/']).trim_start_matches(r"\\?\").to_string();
            if p.chars().count() < 6 {
                continue;
            }
            for spelling in [p.clone(), p.replace('\\', "/"), p.replace('\\', r"\\")] {
                if !v.iter().any(|(x, _)| x.eq_ignore_ascii_case(&spelling)) {
                    v.push((spelling, to));
                }
            }
        }
        v.sort_by_key(|(p, _)| std::cmp::Reverse(p.len()));
        v.into_iter().filter_map(|(p, to)| Regex::new(&format!("(?i){}", regex::escape(&p))).ok().map(|re| (re, to))).collect()
    })
}

/// Strip tokens, keys, passwords, proxy credentials, e-mail addresses, the Windows user name and the user's folders from a text.
/// The configured secret values go first, by value; the patterns catch the rest.
pub fn redact(text: &str) -> String {
    let mut s = remove_known_secrets(text);
    for (re, to) in local_paths() {
        s = re.replace_all(&s, *to).into_owned();
    }
    for (re, to) in rules() {
        s = re.replace_all(&s, *to).into_owned();
    }
    // The user name can also appear outside C:\Users (another drive, a share, a folder called after the person).
    for var in ["USERNAME", "USER"] {
        if let Ok(u) = std::env::var(var) {
            if u.chars().count() >= 3 {
                s = replace_ci(&s, &u, "<user>");
            }
        }
    }
    s
}

fn replace_ci(hay: &str, needle: &str, to: &str) -> String {
    match Regex::new(&format!("(?i){}", regex::escape(needle))) {
        Ok(re) => re.replace_all(hay, to).into_owned(),
        Err(_) => hay.to_string(),
    }
}

/// A JSON document with secret-looking keys blanked, then redacted as text.
pub fn redact_json(v: &Value) -> Value {
    fn walk(v: &Value) -> Value {
        match v {
            Value::Object(m) => Value::Object(
                m.iter()
                    .map(|(k, v)| {
                        let kl = k.to_ascii_lowercase();
                        let secret = ["token", "secret", "password", "apikey", "api_key", "authorization", "access_key", "management_key"].iter().any(|s| kl.contains(s)) && !kl.ends_with("_set") && !v.is_boolean();
                        (k.clone(), if secret && !v.is_null() { json!("<redacted>") } else { walk(v) })
                    })
                    .collect(),
            ),
            Value::Array(a) => Value::Array(a.iter().map(walk).collect()),
            Value::String(s) => Value::String(redact(s)),
            other => other.clone(),
        }
    }
    walk(v)
}

fn read_json(p: &Path) -> Value {
    std::fs::read_to_string(p).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null)
}

/// The last `n` lines of a file, redacted first and cut afterwards: a secret that straddles the cut is removed whole, not left as
/// a fragment no pattern recognises. Only the last 512 KiB are read.
fn redacted_tail(p: &Path, n: usize) -> String {
    const WINDOW: u64 = 512 * 1024;
    let Ok(mut f) = std::fs::File::open(p) else { return String::new() };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let start = len.saturating_sub(WINDOW);
    let mut buf = Vec::new();
    if f.seek(SeekFrom::Start(start)).is_err() || f.read_to_end(&mut buf).is_err() {
        return String::new();
    }
    let mut text = String::from_utf8_lossy(&buf).into_owned();
    if start > 0 {
        // the first line is cut in the middle
        text = text.split_once('\n').map(|(_, rest)| rest.to_string()).unwrap_or_default();
    }
    let text = redact(&text);
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// What the bundle keeps of each access-log line. Everything else in the log (client address, model name, error text, request id,
/// authentication result) stays out. The README of the bundle names exactly these.
pub const ACCESS_FIELDS: [&str; 8] = ["ts", "method", "path", "status", "ms", "stream", "bytes_out", "client_aborted"];

/// The last `n` lines of the gateway access log, reduced to [`ACCESS_FIELDS`].
fn access_summary(p: &Path, n: usize) -> String {
    let Ok(text) = std::fs::read_to_string(p) else { return String::new() };
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(n)..]
        .iter()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .map(|v| {
            let kept: serde_json::Map<String, Value> = ACCESS_FIELDS
                .iter()
                .filter_map(|k| v.get(*k).map(|x| ((*k).to_string(), if *k == "path" { json!(redact(x.as_str().unwrap_or(""))) } else { x.clone() })))
                .collect();
            Value::Object(kept).to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// One block of plain text the user can read: version, system, hardware. No user name, no paths outside the library name.
pub async fn hardware_summary(app: &Arc<App>) -> String {
    let p = app.hardware().await;
    let j = hw::profile_json(&p);
    let gpu = j["gpus"].as_array().map(|g| g.iter().map(|x| format!("{} {} GB video memory (driver {})", x["name"].as_str().unwrap_or(""), x["vram_gb"], x["driver"].as_str().unwrap_or("?"))).collect::<Vec<_>>().join("; ")).unwrap_or_default();
    redact(&format!(
        "Plinth {VERSION} · {} · CPU {} ({} threads) · memory {} GB · graphics {} · interface language {}",
        j["os"].as_str().unwrap_or("Windows"),
        j["cpu"]["name"].as_str().unwrap_or("?"),
        j["cpu"]["threads"],
        j["ram"]["total_gb"],
        if gpu.is_empty() { "none".to_string() } else { gpu },
        crate::i18n::lang(),
    ))
}

/// The last log lines, redacted, newest last.
pub fn log_lines(app: &App, n: usize) -> Vec<String> {
    let g = app.logs.lock().unwrap();
    let skip = g.len().saturating_sub(n);
    g.iter().skip(skip).map(|l| redact(&format!("{} [{}] {}: {}", l.ts_ms, l.level, l.source, l.text))).collect()
}

/// The lines an issue may carry: the last `n` warnings and errors of Plinth's own log, redacted. Information lines (what was opened,
/// which model was loaded, which folder) stay out.
pub fn issue_log_lines(app: &App, n: usize) -> Vec<String> {
    let g = app.logs.lock().unwrap();
    let mut v: Vec<String> = g.iter().rev().filter(|l| matches!(l.level, "warn" | "error")).take(n).map(|l| redact(&format!("{} [{}] {}: {}", l.ts_ms, l.level, l.source, l.text))).collect();
    v.reverse();
    v
}


fn add(zip: &mut zip::ZipWriter<std::fs::File>, name: &str, body: &str, names: &mut Vec<String>) -> Result<(), String> {
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    zip.start_file(name, opts).map_err(|e| e.to_string())?;
    zip.write_all(body.as_bytes()).map_err(|e| e.to_string())?;
    names.push(name.to_string());
    Ok(())
}

/// `settings.json` as it goes into the bundle: the file as it is (the token and the keys are not in it, they live in Windows
/// Credential Manager), with a marker where one is set, and every secret-looking value blanked.
fn settings_for_bundle(file: Value, s: &plinth_runtime::Settings) -> Value {
    let mut v = if file.is_object() { file } else { json!({}) };
    if s.hf_token.is_some() {
        v["hf_token"] = json!("<redacted>");
    }
    if s.modelscope_token.is_some() {
        v["modelscope_token"] = json!("<redacted>");
    }
    for (k, set) in [("access_key", s.remote.access_key.is_some()), ("management_key", s.remote.management_key.is_some())] {
        if set {
            if !v["remote"].is_object() {
                v["remote"] = json!({});
            }
            v["remote"][k] = json!("<redacted>");
        }
    }
    redact_json(&v)
}

/// The README of the bundle: names every file that is in it and says what the access log keeps. Built from the same list the bundle
/// is built from, so it cannot describe a file that is not there or a field that is not kept.
fn bundle_readme(engine_log: bool) -> String {
    format!(
        "Plinth diagnostics package\nVersion {VERSION}\nInterface language {}\n\nContents:\n  summary.txt        version, system, hardware summary\n  settings.json      settings (the token and the keys are not in it; where one is set it says <redacted>)\n  desktop-ui.json    interface preferences (also cleaned)\n  hardware.json      hardware probe result\n  app.log            Plinth's log (last 800 lines)\n  gateway-access.jsonl  the last 100 requests to the unified API, one line each, with only these fields: {}. No client address, model name, error text or chat content.\n  launch.txt         engine command line\n{}\nCleaned: every configured token and key (by value), Hugging Face / GitHub / API tokens, Bearer headers, password=, proxy credentials, email addresses, C:\\Users\\<user name> and your Windows profile folders.\nThis file stays on your computer and is never uploaded automatically. To report a problem, drag it into a GitHub issue.\n",
        crate::i18n::lang(),
        ACCESS_FIELDS.join(", "),
        if engine_log {
            "  engine-stderr.log  the raw output of the current or last engine (last 300 lines), cleaned. Included because you asked for it.\n"
        } else {
            "  (The engine's raw log is not included. Export again with the option on if the engine's output is needed.)\n"
        },
    )
}

/// Write the diagnostics zip into `<data dir>\diagnostics\`. Returns the path and the names of the files in it. The engine's raw
/// log goes in only when `include_engine_log` is true (the user asked for it).
pub async fn export(app: &Arc<App>, include_engine_log: bool) -> Result<Value, String> {
    if let Some(t) = super::feedback::token() {
        track_secret(&t);
    }
    track_secrets(&app.settings());
    // the local management token never leaves this PC's Credential Manager, and no diagnostics file shows it
    if let Some(t) = super::hub::local_token() {
        track_secret(t.expose());
    }
    let summary = hardware_summary(app).await;
    let hw_json = redact_json(&hw::profile_json(&*app.hardware().await));
    let dir = app.store.path().parent().map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("."));
    let out_dir = dir.join("diagnostics");
    std::fs::create_dir_all(&out_dir).map_err(|e| super::errors::err(Code::DiagCreateFolderFailed, &[("path", json!(redact(&out_dir.display().to_string()))), ("detail", json!(e.to_string()))]))?;
    let path = out_dir.join(format!("plinth-diagnostics-{}.zip", plinth_engines::library::utc_compact(SystemTime::now())));
    let settings = settings_for_bundle(read_json(app.store.path()), &app.settings());
    let ui = redact_json(&app.ui.lock().unwrap().clone());
    let app_log = redact(&log_lines(app, 800).join("\n"));
    let run_dir = app.run_dir.lock().unwrap().clone();
    let access = run_dir.as_ref().map(|d| access_summary(&d.join("access.jsonl"), 100)).unwrap_or_default();
    let engine_log = if include_engine_log { run_dir.as_ref().map(|d| redacted_tail(&d.join("stderr.log"), 300)) } else { None };
    let launch = app.launch_spec.lock().unwrap().clone().map(|s| redact(&s)).unwrap_or_default();
    let inst = redact_json(&serde_json::to_value(app.instance.lock().unwrap().clone()).unwrap_or(Value::Null));
    let readme = bundle_readme(include_engine_log);
    let res = (|| -> Result<Vec<String>, String> {
        let f = std::fs::File::create(&path).map_err(|e| super::errors::err(Code::DiagCreateFailed, &[("detail", json!(e.to_string()))]))?;
        let mut zip = zip::ZipWriter::new(f);
        let mut names = vec![];
        add(&mut zip, "README.txt", &readme, &mut names)?;
        add(&mut zip, "summary.txt", &format!("{summary}\nInstance state: {}\n", inst), &mut names)?;
        add(&mut zip, "settings.json", &serde_json::to_string_pretty(&settings).unwrap_or_default(), &mut names)?;
        add(&mut zip, "desktop-ui.json", &serde_json::to_string_pretty(&ui).unwrap_or_default(), &mut names)?;
        add(&mut zip, "hardware.json", &serde_json::to_string_pretty(&hw_json).unwrap_or_default(), &mut names)?;
        add(&mut zip, "app.log", &app_log, &mut names)?;
        if let Some(log) = &engine_log {
            add(&mut zip, "engine-stderr.log", log, &mut names)?;
        }
        add(&mut zip, "gateway-access.jsonl", &access, &mut names)?;
        add(&mut zip, "launch.txt", &launch, &mut names)?;
        zip.finish().map_err(|e| e.to_string())?;
        Ok(names)
    })();
    match res {
        Ok(names) => Ok(json!({ "path": path.to_string_lossy(), "dir": out_dir.to_string_lossy(), "files": names, "engine_log": include_engine_log, "bytes": std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0) })),
        Err(e) => {
            let _ = std::fs::remove_file(&path);
            Err(e)
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configured_secret_values_are_removed_by_value_whatever_they_look_like() {
        // A key made of random characters has no pattern; it is known from the settings.
        let key = "Qk3_xv9ZpLm0aBcD-eFgHiJkLmNoPqRsTuVwXyZ0123";
        let tok = "hf_CONFIGUREDtoken0123456789abcdef";
        let mut s = plinth_runtime::Settings::default();
        s.hf_token = Some(tok.into());
        s.remote.access_key = Some(key.into());
        track_secrets(&s);
        let r = redact(&format!("request with key {key} failed; token {tok}; nested {{\"k\":\"{key}\"}}; short x"));
        assert!(!r.contains(key) && !r.contains(tok), "{r}");
        assert!(r.contains("<secret>") && r.contains("short x"));
        // a value that is too short to be a secret does not blank ordinary words
        track_secret("abc");
        assert_eq!(redact("abc def"), "abc def");
    }

    #[test]
    fn the_windows_profile_folder_is_removed_whatever_the_user_is_called() {
        let Ok(home) = std::env::var("USERPROFILE") else { return };
        for spelling in [home.clone(), home.replace('\\', "/"), home.replace('\\', r"\\")] {
            let r = redact(&format!("opened {spelling}/Documents/x.gguf and {}\\AppData", spelling.to_uppercase()));
            assert!(!r.to_lowercase().contains(&spelling.to_lowercase()), "{spelling} leaked: {r}");
            assert!(r.contains("<home>"), "{r}");
        }
    }

    #[test]
    fn the_engine_log_is_redacted_before_it_is_cut_to_the_last_lines() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("stderr.log");
        let key = "RandomKeyValue0123456789abcdefXYZ";
        let mut s = plinth_runtime::Settings::default();
        s.remote.management_key = Some(key.into());
        track_secrets(&s);
        std::fs::write(&p, format!("one\ntwo\nthe key is {key} here\nfour with hf_abcdefghijklmnopqrstuvwxyz0123\nfive")).unwrap();
        let t = redacted_tail(&p, 3);
        assert_eq!(t.lines().count(), 3);
        assert!(!t.contains(key) && !t.contains("hf_abcdef"), "{t}");
    }

    #[test]
    fn the_access_log_in_the_bundle_has_only_the_fields_the_readme_names() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("access.jsonl");
        // the real line format of the gateway (gateway/mod.rs, LogGuard)
        let line = json!({ "ts": "2025-01-01T00:00:00Z", "id": "r-1", "method": "POST", "path": "/v1/chat/completions?key=hf_abcdefghijklmnopqrstuvwxyz0123", "status": 200, "ms": 12, "stream": true,
            "model": "Qwen3-0.6B", "backend_port": 18001, "translated": false, "bytes_out": 99, "client_aborted": false, "error": "boom for alice@example.com", "client": "192.168.1.20:5555", "remote": true, "auth": "key" });
        std::fs::write(&p, format!("{line}\nnot json\n{line}\n")).unwrap();
        let out = access_summary(&p, 100);
        assert_eq!(out.lines().count(), 2, "{out}");
        for l in out.lines() {
            let v: Value = serde_json::from_str(l).unwrap();
            let keys: Vec<&str> = v.as_object().unwrap().keys().map(|k| k.as_str()).collect();
            assert!(keys.iter().all(|k| ACCESS_FIELDS.contains(k)), "{keys:?}");
            assert_eq!(keys.len(), ACCESS_FIELDS.len(), "every named field is there: {keys:?}");
        }
        for leak in ["Qwen3", "192.168", "alice", "boom", "hf_abcdef", "r-1", "backend_port", "auth"] {
            assert!(!out.contains(leak), "{leak} leaked: {out}");
        }
        // the README names each field and says the engine log is out unless asked for
        let readme = bundle_readme(false);
        assert!(ACCESS_FIELDS.iter().all(|f| readme.contains(f)));
        assert!(readme.contains("raw log is not included") && !readme.contains("engine-stderr.log  the raw output"));
        assert!(bundle_readme(true).contains("engine-stderr.log  the raw output"));
    }

    #[test]
    fn the_bundle_settings_say_where_a_secret_is_set_and_never_show_it() {
        let mut s = plinth_runtime::Settings::default();
        s.hf_token = Some("hf_SETbutHIDDEN0123456789".into());
        s.remote.access_key = Some("access-key-0123456789abcdefghij".into());
        let v = settings_for_bundle(json!({ "language": "en", "remote": { "enabled": true } }), &s);
        assert_eq!(v["hf_token"], "<redacted>");
        assert_eq!(v["remote"]["access_key"], "<redacted>");
        assert!(v["remote"].get("management_key").is_none());
        assert_eq!(v["remote"]["enabled"], true);
        assert!(!v.to_string().contains("SETbutHIDDEN"));
    }

    #[test]
    fn the_local_management_token_is_removed_by_value_and_as_a_header() {
        let tok = plinth_runtime::local_token::LocalToken::generate().unwrap();
        // known by value (this is what `hub::local_token` does the moment it has the token), in any text
        track_secret(tok.expose());
        let r = redact(&format!("calling with {} in a message", tok.expose()));
        assert!(!r.contains(tok.expose()), "{r}");
        // and as a header line, even when the value is not known to this process
        let r = redact("x-plinth-local-token: Zm9vYmFyYmF6cXV4MTIzNDU2Nzg5MGFiY2RlZmdoaWo");
        assert!(!r.contains("Zm9vYmFy"), "{r}");
        let r = redact(r#"{"x-plinth-local-token": "Zm9vYmFyYmF6cXV4MTIzNDU2Nzg5MGFiY2RlZmdoaWo"}"#);
        assert!(!r.contains("Zm9vYmFy"), "{r}");
    }

    #[test]
    fn tokens_keys_and_headers_are_removed() {
        let s = "token hf_abcdefghijklmnopqrstuvwxyz0123 and ghp_abcdefghijklmnopqrstuvwx and sk-abcdefghijklmnop1234 Authorization: Bearer abcdef0123456789xyz";
        let r = redact(s);
        for leak in ["hf_abcdef", "ghp_abcdef", "sk-abcdef", "abcdef0123456789xyz"] {
            assert!(!r.contains(leak), "{leak} leaked: {r}");
        }
        assert!(r.contains("<hf-token>") && r.contains("<github-token>") && r.contains("<api-key>"));
    }

    #[test]
    fn json_and_env_style_secrets_are_removed() {
        let r = redact(r#"{"hf_token": "hf_realvalue_that_is_long_enough_123", "api_key": "plainsecret", "gateway_port": 17870} API_KEY=abc123def PASSWORD='p w'"#);
        assert!(!r.contains("realvalue") && !r.contains("plainsecret") && !r.contains("abc123def") && !r.contains("p w"), "{r}");
        assert!(r.contains("17870"));
    }

    #[test]
    fn proxy_credentials_and_emails_are_removed() {
        let r = redact("proxy http://alice:s3cret@127.0.0.1:7890 and bob@example.com and https://ghp_abcdefghijklmnopqrstu@github.com/x");
        assert!(!r.contains("alice") && !r.contains("s3cret") && !r.contains("bob@") && !r.contains("ghp_abc"), "{r}");
        assert!(r.contains("127.0.0.1:7890"));
    }

    #[test]
    fn user_name_paths_are_removed_in_every_spelling() {
        let r = redact(r#"C:\Users\Zhang San\AppData\Roaming\Plinth and C:/Users/zhang/x and "C:\\Users\\li\\data""#);
        assert!(!r.contains("Zhang") && !r.contains("zhang") && !r.contains("\\li\\"), "{r}");
        assert!(r.contains(r"C:\Users\<user>\AppData") || r.contains(r"C:\Users\<user> San"), "{r}");
    }

    #[test]
    fn secret_keys_in_json_documents_are_blanked_but_flags_stay() {
        let v = json!({ "hf_token": "hf_abc", "token_set": true, "endpoints": ["https://hf-mirror.com"], "nested": { "client_secret": "x", "proxy": "http://u:p@h:1" } });
        let r = redact_json(&v);
        assert_eq!(r["hf_token"], "<redacted>");
        assert_eq!(r["token_set"], true);
        assert_eq!(r["nested"]["client_secret"], "<redacted>");
        assert!(!r["nested"]["proxy"].as_str().unwrap().contains("u:p"));
        assert_eq!(r["endpoints"][0], "https://hf-mirror.com");
    }
}
