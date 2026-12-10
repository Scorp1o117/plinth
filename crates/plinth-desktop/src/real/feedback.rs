//! Feedback: a prefilled GitHub issue, a one-click Star through the device flow, and the links.
//!
//! * The repository and the OAuth client id come from the build configuration (`crate::release`, `release-config.env`),
//!   empty by default. The settings `feedback_repo`, `github_client_id`, `github_api_base` and `github_login_base` override them,
//!   so a fork or a test server is a settings change. With no repository nothing is opened and the user is told why.
//! * The sign-in token lives only in Windows Credential Manager (target `Plinth/github`, or `PLINTH_CRED_TARGET`).
//!   It is never written to the settings, the logs or the diagnostics.
//! * Without a sign-in (or without a client id) the Star button opens the repository page.
//! * The issue is a URL the browser opens; nothing is sent from here. It is built from a fixed list of fields (title, version,
//!   hardware summary, failed step, and optionally the last warnings and errors of Plinth's own log), every text redacted before
//!   it is cut. The page shows that exact content first; the browser opens only for the address that was shown (`preview_id`).
//!   Long logs are cut to keep the URL short, and the user is told to attach the diagnostics zip.

use super::{
    diag,
    errors::err,
    state::{now_ms, App},
};
use plinth_core::msg::{Code, Coded};
use serde_json::{json, Value};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tauri::{AppHandle, Emitter};

pub const DEFAULT_HF_REPO: &str = "SC117/Qwen4-35B-A3B-abliterated-UD-GGUF";
/// A pre-filled issue URL longer than this is shortened (browsers and GitHub accept more; proxies and chat apps do not).
pub const MAX_URL_CHARS: usize = 6000;

fn cfg(app: &App, key: &str, default: &str) -> String {
    app.ui.lock().unwrap().get(key).and_then(|v| v.as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| default.to_string())
}

/// The repository to talk to: the setting, else the build configuration. `None`: not published yet.
pub fn repo(app: &App) -> Option<String> {
    let r = cfg(app, "feedback_repo", crate::release::repo().unwrap_or(""));
    valid_repo(&r).then_some(r)
}

fn need_repo(app: &App) -> Result<String, String> {
    repo(app).ok_or_else(|| err(Code::FbRepoNotPublished, &[]))
}

fn client_id(app: &App) -> String {
    cfg(app, "github_client_id", crate::release::client_id())
}

pub fn valid_repo(r: &str) -> bool {
    let mut parts = r.split('/');
    let ok = |s: &str| !s.is_empty() && s.len() <= 100 && !s.chars().all(|c| c == '.') && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    matches!((parts.next(), parts.next(), parts.next()), (Some(a), Some(b), None) if ok(a) && ok(b))
}

fn web_base(app: &App) -> String {
    cfg(app, "github_login_base", "https://github.com").trim_end_matches('/').to_string()
}

fn api_base(app: &App) -> String {
    cfg(app, "github_api_base", "https://api.github.com").trim_end_matches('/').to_string()
}

/// Percent-encode for a query value (RFC 3986 unreserved characters stay).
pub fn enc(s: &str) -> String {
    let mut o = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            o.push(b as char);
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
}

// ---- Credential Manager ---------------------------------------------------------------------------------------------

fn cred_target() -> String {
    std::env::var("PLINTH_CRED_TARGET").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "Plinth/github".into())
}

/// The Credential Manager calls live in `plinth_runtime::secrets` (one implementation, also used for the Hugging Face token and the
/// remote keys). These wrappers add the interface error code.
mod cred {
    use super::{err, Code};
    use serde_json::json;

    pub fn write(target: &str, secret: &str) -> Result<(), String> {
        plinth_runtime::secrets::os_write(target, secret).map_err(|e| err(Code::FbCredWriteFailed, &[("detail", json!(e))]))
    }

    pub fn read(target: &str) -> Option<String> {
        plinth_runtime::secrets::os_read(target).ok().flatten()
    }

    pub fn delete(target: &str) -> bool {
        plinth_runtime::secrets::os_delete(target)
    }
}

pub fn token() -> Option<String> {
    cred::read(&cred_target()).filter(|t| !t.is_empty())
}

// ---- Opening addresses ----------------------------------------------------------------------------------------------

/// Only web addresses: https anywhere, http to this machine (tests). Anything else (file:, javascript:, a program) is refused.
pub fn url_allowed(url: &str) -> bool {
    let l = url.trim();
    if l.len() > 12000 || l.chars().any(|c| c.is_control() || c == ' ') {
        return false;
    }
    super::urlcheck::https_or_loopback_http(l)
}

/// Open an address in the default browser. With `PLINTH_OPEN_LOG=<file>` the address is appended to that file instead
/// (the tests read it; no browser starts).
pub fn open_external(app: &Arc<App>, h: &AppHandle, url: &str) -> Result<(), String> {
    if !url_allowed(url) {
        return Err(err(Code::FbNotWebUrl, &[]));
    }
    if let Some(f) = std::env::var_os("PLINTH_OPEN_LOG") {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new().create(true).append(true).open(f).map_err(|e| e.to_string())?;
        writeln!(file, "{url}").map_err(|e| e.to_string())?;
        app.log(h, "info", "feedback", "(Test mode) The address was written to the record file and no browser was opened");
        return Ok(());
    }
    use tauri_plugin_opener::OpenerExt;
    h.opener().open_url(url, None::<&str>).map_err(|e| err(Code::FbOpenBrowserFailed, &[("detail", json!(e.to_string()))]))
}

/// Show a file in its folder, or open a folder itself. A folder is opened (the prepare page's "open the model folder",
/// issues #75 and #94); a file is revealed in the folder that holds it.
pub fn reveal(h: &AppHandle, path: &str) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    if std::env::var_os("PLINTH_OPEN_LOG").is_some() {
        return Ok(());
    }
    let done = if std::path::Path::new(path).is_dir() {
        h.opener().open_path(path, None::<&str>)
    } else {
        h.opener().reveal_item_in_dir(path)
    };
    done.map_err(|e| err(Code::FbOpenFolderFailed, &[("detail", json!(e.to_string()))]))
}

// ---- Info and links -------------------------------------------------------------------------------------------------

/// The project's website. It is its own address, not a repository path: the site is live while the repository may not be.
pub const SITE_URL: &str = "https://plinth.sc117.org/";

/// The addresses the Help page offers. Without a repository the GitHub ones are empty strings (nothing to open).
pub fn links(app: &App) -> Value {
    let web = web_base(app);
    let hf = cfg(app, "hf_discussion_repo", DEFAULT_HF_REPO);
    let hf = if valid_repo(&hf) { hf } else { DEFAULT_HF_REPO.to_string() };
    let hf_discussions = format!("https://huggingface.co/{hf}/discussions");
    match repo(app) {
        Some(repo) => json!({
            "website": SITE_URL,
            "repo": format!("{web}/{repo}"),
            "bug": format!("{web}/{repo}/issues/new?template=bug.yml"),
            "feature": format!("{web}/{repo}/issues/new?template=feature.yml"),
            "issues": format!("{web}/{repo}/issues"),
            "discussions": format!("{web}/{repo}/discussions"),
            "hf_discussions": hf_discussions,
        }),
        None => json!({ "website": SITE_URL, "repo": "", "bug": "", "feature": "", "issues": "", "discussions": "", "hf_discussions": hf_discussions }),
    }
}

pub fn info(app: &App) -> Value {
    let client_id = client_id(app);
    let signed = token().is_some();
    let login = app.ui.lock().unwrap().get("github_login").and_then(|v| v.as_str()).map(|s| s.to_string());
    json!({
        "repo": repo(app).unwrap_or_default(), "repo_published": repo(app).is_some(), "links": links(app), "signed_in": signed, "login": if signed { login } else { None },
        "can_sign_in": !client_id.is_empty() && repo(app).is_some(), "version": diag::VERSION,
    })
}

// ---- Issue ----------------------------------------------------------------------------------------------------------

#[derive(serde::Deserialize)]
pub struct IssueReq {
    #[serde(default)]
    pub what: String,
    #[serde(default)]
    pub why: String,
    #[serde(default)]
    pub step: String,
    /// The failure as the UI has it, a code with parameters: the issue is written in English whatever the interface language.
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub params: serde_json::Map<String, Value>,
    /// Add the last warnings and errors of Plinth's log. On unless the user turns it off.
    #[serde(default = "yes")]
    pub include_logs: bool,
    /// The preview this call opens (`issue_open`). Without a matching preview nothing opens; a new preview is returned instead.
    #[serde(default)]
    pub preview_id: Option<String>,
}

fn yes() -> bool {
    true
}

impl Default for IssueReq {
    fn default() -> Self {
        IssueReq { what: String::new(), why: String::new(), step: String::new(), code: None, params: Default::default(), include_logs: true, preview_id: None }
    }
}

/// The last preview: (id, answer including the address). `issue_open` opens only this address.
static PREVIEW: Mutex<Option<(String, Value)>> = Mutex::new(None);

fn clip(s: &str, n: usize) -> String {
    let t: String = s.chars().take(n).collect();
    if t.chars().count() < s.chars().count() {
        format!("{t}…")
    } else {
        t
    }
}

/// Assemble the issue address. Pure, so the length rule can be tested.
pub fn build_issue_url(base: &str, repo: &str, title: &str, version: &str, hardware: &str, step: &str, logs: &[String]) -> Value {
    let make = |hw: &str, lg: &str| format!("{base}/{repo}/issues/new?template=bug.yml&title={}&version={}&hardware={}&step={}&logs={}", enc(title), enc(version), enc(hw), enc(step), enc(lg));
    let full = logs.join("\n");
    let url = make(hardware, &full);
    if url.chars().count() <= MAX_URL_CHARS {
        return json!({ "url": url, "length": url.chars().count(), "log_lines_included": logs.len(), "log_lines_total": logs.len(), "attach_diagnostics": false, "limit": MAX_URL_CHARS, "hardware": hardware, "logs_text": full });
    }
    // Keep the newest lines; drop the oldest until it fits.
    let note = "(The log is too long, so only the last lines are here. Drag the diagnostics zip into this box and submit it too.)";
    let mut keep = logs.len();
    let mut hw = hardware.to_string();
    loop {
        let start = logs.len() - keep;
        let lg = format!("{note}\n{}", logs[start..].join("\n"));
        let url = make(&hw, &lg);
        if url.chars().count() <= MAX_URL_CHARS {
            return json!({ "url": url, "length": url.chars().count(), "log_lines_included": keep, "log_lines_total": logs.len(), "attach_diagnostics": true, "limit": MAX_URL_CHARS, "hardware": hw, "logs_text": lg });
        }
        if keep > 0 {
            keep = if keep > 4 { keep * 2 / 3 } else { keep - 1 };
        } else if hw.chars().count() > 80 {
            hw = clip(&hw, 80);
        } else {
            let url = make("", note);
            return json!({ "url": url, "length": url.chars().count(), "log_lines_included": 0, "log_lines_total": logs.len(), "attach_diagnostics": true, "limit": MAX_URL_CHARS, "hardware": "", "logs_text": note });
        }
    }
}

/// The title and the failed step of an issue. Every text is redacted first and cut afterwards: a secret that sits across the cut
/// would otherwise survive as a fragment.
fn issue_texts(req: &IssueReq) -> (String, String) {
    let coded_step = req.code.as_deref().and_then(plinth_core::msg::Code::parse).map(|c| Coded { code: c, params: req.params.clone() }.english());
    let step = if let Some(s) = coded_step {
        clip(&diag::redact(&s), 300)
    } else if req.step.trim().is_empty() && req.why.trim().is_empty() {
        "(no failed step was recorded)".to_string()
    } else {
        [req.step.trim(), req.why.trim()].iter().filter(|s| !s.is_empty()).map(|s| clip(&diag::redact(s), 300)).collect::<Vec<_>>().join(" — ")
    };
    let what = diag::redact(req.what.trim());
    let title = if what.is_empty() { "[Bug] ".to_string() } else { format!("[Bug] {}", clip(&what, 70)) };
    (title, step)
}

/// The last preview, if `id` names it. Taking it clears it, so one preview opens one page once.
fn take_preview(id: Option<&str>) -> Option<Value> {
    let mut g = PREVIEW.lock().unwrap();
    match (id, g.as_ref()) {
        (Some(id), Some((sid, _))) if id == sid => g.take().map(|(_, v)| v),
        _ => None,
    }
}

/// The prefilled new-issue page. Errors with `FbRepoNotPublished` when there is no repository to file it in.
pub async fn issue_prefill(app: &Arc<App>, req: IssueReq) -> Result<Value, String> {
    let repo = need_repo(app)?;
    if let Some(t) = token() {
        diag::track_secret(&t);
    }
    let hardware = diag::hardware_summary(app).await;
    let logs = if req.include_logs { diag::issue_log_lines(app, 20) } else { Vec::new() };
    let (title, step) = issue_texts(&req);
    let mut v = build_issue_url(&web_base(app), &repo, &title, diag::VERSION, &diag::redact(&hardware), &step, &logs);
    let id = app.next_id("issue");
    v["title"] = json!(title);
    v["version"] = json!(diag::VERSION);
    v["step"] = json!(step);
    v["logs_requested"] = json!(req.include_logs);
    v["preview_id"] = json!(id);
    v["opened"] = json!(false);
    *PREVIEW.lock().unwrap() = Some((id, v.clone()));
    Ok(v)
}

/// Open the address the user was shown. `Ok` with `opened: false` and a new preview when `preview_id` does not name the last preview
/// (nothing is opened then, the page shows the new content first).
pub async fn issue_open(app: &Arc<App>, h: &AppHandle, req: IssueReq) -> Result<Value, String> {
    match take_preview(req.preview_id.as_deref()) {
        Some(mut v) => {
            open_external(app, h, v["url"].as_str().unwrap_or_default())?;
            v["opened"] = json!(true);
            Ok(v)
        }
        None => {
            let mut v = issue_prefill(app, req).await?;
            v["opened"] = json!(false);
            Ok(v)
        }
    }
}

// ---- GitHub device flow ---------------------------------------------------------------------------------------------

static FLOW: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);

fn client(app: &App) -> Result<reqwest::Client, String> {
    let mut b = reqwest::Client::builder().timeout(Duration::from_secs(20)).user_agent(format!("Plinth/{}", diag::VERSION));
    // No proxy in settings: leave the builder alone so the system proxy applies (issue #83 — `no_proxy()` cut off
    // machines that reach GitHub only through their system proxy). A bad proxy string is a visible error.
    match super::errors::parse_proxy(&app.settings().proxy, Code::FbProxyBad) {
        Ok(Some(p)) => b = b.proxy(reqwest::Proxy::all(p).map_err(|e| super::errors::coded_string(&Coded::new(Code::FbProxyBad).with("detail", e.to_string())))?),
        Ok(None) => {}
        Err(e) => return Err(super::errors::coded_string(&e)),
    }
    b.build().map_err(|e| e.to_string())
}

fn form(pairs: &[(&str, &str)]) -> String {
    pairs.iter().map(|(k, v)| format!("{}={}", enc(k), enc(v))).collect::<Vec<_>>().join("&")
}

async fn post_form(c: &reqwest::Client, url: &str, body: String) -> Result<Value, String> {
    let r = c
        .post(url)
        .header("Accept", "application/json")
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(body)
        .send()
        .await
        .map_err(|e| err(Code::FbGithubUnreachable, &[("detail", json!(e.to_string()))]))?;
    let status = r.status();
    let text = r.text().await.map_err(|e| e.to_string())?;
    serde_json::from_str::<Value>(&text).map_err(|_| err(Code::FbGithubBadAnswer, &[("status", json!(status.as_u16()))]))
}

fn emit_state(h: &AppHandle, state: &str, extra: Value) {
    let mut p = json!({ "state": state, "ts_ms": now_ms() });
    if let (Value::Object(a), Value::Object(b)) = (&mut p, extra) {
        a.extend(b);
    }
    let _ = h.emit("github://state", p);
}

/// Begin the device flow: returns the code to show, polls in the background, stores the token on success.
pub async fn signin_start(app: &Arc<App>, h: &AppHandle, then_star: bool) -> Result<Value, String> {
    need_repo(app)?;
    let client_id = client_id(app);
    if client_id.is_empty() {
        return Err(err(Code::FbNoClientId, &[]));
    }
    if let Some(old) = FLOW.lock().unwrap().take() {
        old.store(true, Ordering::SeqCst);
    }
    let c = client(app)?;
    let login = web_base(app);
    let v = post_form(&c, &format!("{login}/login/device/code"), form(&[("client_id", &client_id), ("scope", "public_repo")])).await?;
    if let Some(e) = v["error"].as_str() {
        return Err(err(Code::FbNoDeviceCode, &[("detail", json!(v["error_description"].as_str().unwrap_or(e)))]));
    }
    let (device, user_code, uri) = (
        v["device_code"].as_str().ok_or_else(|| err(Code::FbNoDeviceCode, &[("detail", json!("device_code"))]))?.to_string(),
        v["user_code"].as_str().ok_or_else(|| err(Code::FbNoDeviceCode, &[("detail", json!("user_code"))]))?.to_string(),
        v["verification_uri"].as_str().unwrap_or("https://github.com/login/device").to_string(),
    );
    let expires = v["expires_in"].as_u64().unwrap_or(900);
    let mut interval = v["interval"].as_u64().unwrap_or(5).max(1);
    let stop = Arc::new(AtomicBool::new(false));
    *FLOW.lock().unwrap() = Some(stop.clone());
    app.log(h, "info", "feedback", "GitHub sign-in: got the code, waiting for you to confirm in the browser (the code itself is not logged)");
    let _ = open_external(app, h, &uri);
    let (app2, h2) = (app.clone(), h.clone());
    let out = json!({ "user_code": user_code, "verification_uri": uri, "expires_in": expires, "interval": interval });
    emit_state(h, "pending", out.clone());
    tauri::async_runtime::spawn(async move {
        let deadline = std::time::Instant::now() + Duration::from_secs(expires);
        loop {
            tokio::time::sleep(Duration::from_secs(interval)).await;
            if stop.load(Ordering::SeqCst) {
                return emit_state(&h2, "cancelled", json!({ "message": Coded::new(Code::FbCancelled).to_json() }));
            }
            if std::time::Instant::now() > deadline {
                return emit_state(&h2, "expired", json!({ "message": Coded::new(Code::FbExpired).to_json() }));
            }
            let r = post_form(&c, &format!("{login}/login/oauth/access_token"), form(&[("client_id", &client_id), ("device_code", &device), ("grant_type", "urn:ietf:params:oauth:grant-type:device_code")])).await;
            let v = match r {
                Ok(v) => v,
                Err(e) => {
                    app2.log(&h2, "warn", "feedback", e);
                    continue;
                }
            };
            match v["error"].as_str() {
                Some("authorization_pending") => continue,
                Some("slow_down") => {
                    interval += 5;
                    continue;
                }
                Some("expired_token") => return emit_state(&h2, "expired", json!({ "message": Coded::new(Code::FbExpired).to_json() })),
                Some("access_denied") => return emit_state(&h2, "denied", json!({ "message": Coded::new(Code::FbDenied).to_json() })),
                Some(e) => return emit_state(&h2, "error", json!({ "message": Coded::new(Code::FbLoginFailed).with("detail", v["error_description"].as_str().unwrap_or(e)).to_json() })),
                None => {}
            }
            let Some(tok) = v["access_token"].as_str() else { return emit_state(&h2, "error", json!({ "message": Coded::new(Code::FbNoToken).to_json() })) };
            if let Err(e) = cred::write(&cred_target(), tok) {
                return emit_state(&h2, "error", json!({ "message": e }));
            }
            // The name is only for display; the token itself never leaves the credential store.
            let login_name = get_login(&c, &api_base(&app2), tok).await;
            {
                let mut ui = app2.ui.lock().unwrap();
                ui["github_login"] = json!(login_name.clone().unwrap_or_default());
            }
            app2.save_ui();
            app2.log(&h2, "info", "feedback", format!("Signed in to GitHub{}. The token is stored in Windows Credential Manager", login_name.as_deref().map(|n| format!(" ({n})")).unwrap_or_default()));
            emit_state(&h2, "signed_in", json!({ "login": login_name, "message": Coded::new(Code::FbSignedIn).to_json() }));
            if then_star {
                let r = star(&app2, &h2).await;
                emit_state(&h2, "starred", r.unwrap_or_else(|e| json!({ "ok": false, "message": e })));
            }
            return;
        }
    });
    Ok(out)
}

async fn get_login(c: &reqwest::Client, api: &str, tok: &str) -> Option<String> {
    let r = c.get(format!("{api}/user")).header("Accept", "application/vnd.github+json").bearer_auth(tok).send().await.ok()?;
    r.json::<Value>().await.ok()?["login"].as_str().map(|s| s.to_string())
}

pub fn signin_cancel() {
    if let Some(f) = FLOW.lock().unwrap().take() {
        f.store(true, Ordering::SeqCst);
    }
}

pub fn signout(app: &Arc<App>, h: &AppHandle) -> Value {
    signin_cancel();
    let removed = cred::delete(&cred_target());
    {
        let mut ui = app.ui.lock().unwrap();
        ui["github_login"] = json!("");
    }
    app.save_ui();
    app.log(h, "info", "feedback", "Signed out of GitHub. The credential was removed from Credential Manager");
    json!({ "signed_out": removed })
}

/// Star the repository with the stored token.
pub async fn star(app: &Arc<App>, h: &AppHandle) -> Result<Value, String> {
    let Some(tok) = token() else { return Err(err(Code::FbNotSignedIn, &[])) };
    let repo = need_repo(app)?;
    let c = client(app)?;
    let r = c
        .put(format!("{}/user/starred/{repo}", api_base(app)))
        .header("Accept", "application/vnd.github+json")
        .header("Content-Length", "0")
        .bearer_auth(tok)
        .send()
        .await
        .map_err(|e| err(Code::FbGithubUnreachable, &[("detail", json!(e.to_string()))]))?;
    match r.status().as_u16() {
        204 | 304 => {
            app.log(h, "info", "feedback", format!("Starred {repo}"));
            Ok(json!({ "ok": true, "repo": repo, "message": Coded::new(Code::FbStarred).to_json() }))
        }
        401 | 403 => {
            cred::delete(&cred_target());
            Err(err(Code::FbTokenRevoked, &[]))
        }
        s => Err(err(Code::FbStarFailed, &[("status", json!(s))])),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_names_are_checked() {
        assert!(valid_repo("owner/name"));
        assert!(!valid_repo("owner"));
        assert!(!valid_repo("a/b/c"));
        assert!(!valid_repo("a/b?x=1"));
        assert!(!valid_repo("../x"));
    }

    #[test]
    fn short_issue_urls_keep_every_log_line() {
        let logs: Vec<String> = (0..5).map(|i| format!("line {i}")).collect();
        let v = build_issue_url("https://github.com", "owner/name", "[Bug] x", "0.1.0", "RTX 5090", "download", &logs);
        assert_eq!(v["attach_diagnostics"], json!(false));
        assert_eq!(v["log_lines_included"], json!(5));
        assert!(v["url"].as_str().unwrap().starts_with("https://github.com/owner/name/issues/new?template=bug.yml&title=%5BBug%5D%20x&version=0.1.0"));
    }

    #[test]
    fn long_logs_are_cut_and_the_diagnostics_zip_is_asked_for() {
        let logs: Vec<String> = (0..400).map(|i| format!("2025-01-01 error engine: something went wrong in step {i} with a long explanation attached")).collect();
        let v = build_issue_url("https://github.com", "owner/name", "[Bug] x", "0.1.0", "RTX 5090 32 GB, 64 GB RAM", "convert", &logs);
        assert_eq!(v["attach_diagnostics"], json!(true));
        let len = v["url"].as_str().unwrap().chars().count();
        assert!(len <= MAX_URL_CHARS, "{len}");
        assert!(v["log_lines_included"].as_u64().unwrap() < 400);
        // the newest lines are the ones kept
        assert!(v["url"].as_str().unwrap().contains("step%20399"));
    }

    #[test]
    fn a_secret_across_the_cut_does_not_survive_as_a_fragment() {
        let key = "RandomIssueKey0123456789abcdefXYZ";
        let mut s = plinth_runtime::Settings::default();
        s.remote.access_key = Some(key.into());
        diag::track_secrets(&s);
        // the key starts a few characters before the 300 limit
        let step = format!("{}{key} tail", "x".repeat(295));
        let (_, got) = issue_texts(&IssueReq { step, ..IssueReq::default() });
        assert!(!got.contains("RandomIss"), "a fragment of the key is left: {got}");
        let (title, _) = issue_texts(&IssueReq { what: format!("{}{key}", "y".repeat(66)), ..IssueReq::default() });
        assert!(!title.contains("RandomIss"), "{title}");
    }

    #[test]
    fn only_the_shown_preview_opens_and_only_once() {
        *PREVIEW.lock().unwrap() = Some(("issue-1".into(), json!({ "url": "https://github.com/o/r/issues/new?x=1" })));
        assert!(take_preview(None).is_none(), "no id");
        assert!(take_preview(Some("issue-2")).is_none(), "another preview");
        assert_eq!(take_preview(Some("issue-1")).unwrap()["url"], "https://github.com/o/r/issues/new?x=1");
        assert!(take_preview(Some("issue-1")).is_none(), "opened once");
    }

    #[test]
    fn only_web_addresses_open() {
        assert!(url_allowed("https://github.com/owner/name"));
        assert!(url_allowed("http://127.0.0.1:9000/x"));
        assert!(!url_allowed("http://example.com"));
        assert!(!url_allowed("http://127.0.0.1.evil.test/x"));
        assert!(!url_allowed("file:///C:/Windows/System32/calc.exe"));
        assert!(!url_allowed("javascript:alert(1)"));
        assert!(!url_allowed("https://x.com/a b"));
    }

    #[test]
    fn encoding_leaves_unreserved_and_escapes_the_rest() {
        assert_eq!(enc("a b/中"), "a%20b%2F%E4%B8%AD");
        assert_eq!(enc("A-z_0.~"), "A-z_0.~");
    }
}
