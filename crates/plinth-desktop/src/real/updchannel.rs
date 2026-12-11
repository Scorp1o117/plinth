//! The signed update channel: fetch `latest.json` from the ordered sources, verify the detached signature and gate the
//! manifest before the Windows or Linux update flow may use a URL, a sha256 or a size from it.
//!
//! The pure half — signature, trusted comment, downgrade, staleness, replay, mirror rewriting — lives in
//! `plinth_core::appupdate::trust` and is unit-tested without a network. This module is the part that talks to the
//! network, chooses the source order, keeps the last accepted manifest and hands the verified manifest to the platform
//! flows.
//!
//! * **Source order.** A user mirror (the `update_sources` setting) comes first, then the legacy `update_endpoint`
//!   setting, then the GitHub release asset and the signed copy on Pages. A source that fails at the network/HTTP level,
//!   serves a broken or stale manifest, or offers a downgrade is followed by the next source. A signature that is
//!   present and wrong stops the walk: that is not a mirror to try later, that is an attack.
//! * **Pages is metadata only.** `https://plinth.sc117.org/updates/latest.json` carries the manifest and its
//!   `.minisig`; the package still comes from the release asset or from `update_package_base` (a mirror).
//! * **No binary on Pages, no blind rewrite.** A package URL is rewritten only through
//!   `trust::mirror_package_url`, which validates the GitHub asset and the mirror base and recomputes the expected path.
//! * **Migration.** A build without an embedded key accepts the old unsigned manifest (and the card says it was not
//!   signed); a build with a key refuses unsigned manifests but still never installs a package whose own signature or
//!   sha256/size fails.

use super::{
    errors::coded_string,
    state::{now_ms, App},
};
use plinth_core::appupdate::trust::{
    self, final_error, now_unix, Accepted, AcceptedState, GateError, SourceSpec, Trust, Verdict,
};
use plinth_core::appupdate::Manifest;
use plinth_core::msg::{Code, Coded};
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    time::Duration,
};
use tauri::AppHandle;

/// How long one source may take (connect, headers and the manifest body). A blocked source costs this, once, then the
/// next source is asked. Kept short: the signed Pages copy is usually one hop away.
pub const SOURCE_TIMEOUT_SECS: u64 = 8;
/// The manifest is small; a body larger than this is not a manifest.
const MAX_MANIFEST: usize = trust::MAX_MANIFEST_BYTES;

/// The ordered sources and the trust settings for this build and these settings.
#[derive(Debug, Clone)]
pub struct Channel {
    pub sources: Vec<SourceSpec>,
    pub trust: Trust,
}

/// What the update card shows about the sources without asking them.
pub fn channel_view(app: &App) -> Value {
    let ch = channel(app);
    let sources: Vec<Value> = ch
        .as_ref()
        .map(|c| c.sources.iter().map(|s| json!({ "label": s.label, "manifest": s.manifest_url, "package_base": s.package_base })).collect())
        .unwrap_or_default();
    json!({
        "sources": sources,
        "manifest_signed": ch.as_ref().ok().is_some_and(|c| c.trust.enforced()),
        // The package key (tauri.conf.json) is the one the Windows installer is verified with; it is separate.
        "manifest_keys": ch.as_ref().ok().map(|c| c.trust.keys.len()).unwrap_or(0),
    })
}

/// Build the ordered source list. Anything unusable in `update_sources` was refused when it was saved; a hand-edited
/// file is checked again here and a bad entry is skipped rather than silently shifting the order.
pub fn channel(app: &App) -> Result<Channel, Coded> {
    let (sources_setting, legacy, package_base) = {
        let ui = app.ui.lock().unwrap();
        (
            ui.get("update_sources").cloned().unwrap_or(Value::Null),
            ui.get("update_endpoint").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string),
            ui.get("update_package_base").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string),
        )
    };
    let base = match package_base {
        None => None,
        Some(b) => Some(trust::parse_package_base(&b).map_err(|e| Coded::new(Code::AppUpdateEndpointHttps).with("detail", e.to_string()))?),
    };
    let mut sources: Vec<SourceSpec> = Vec::new();
    if let Some(ep) = legacy {
        if !super::urlcheck::https_or_loopback_http(&ep) {
            return Err(Coded::new(Code::AppUpdateEndpointHttps));
        }
        sources.push(SourceSpec { label: "setting".into(), manifest_url: ep, package_base: base.clone() });
    }
    if let Ok(configured) = trust::sources_from_json(&sources_setting) {
        for mut s in configured {
            if !super::urlcheck::https_or_loopback_http(&s.manifest_url) {
                continue;
            }
            if s.package_base.is_none() {
                s.package_base = base.clone();
            }
            sources.push(s);
        }
    }
    for mut s in crate::release::default_update_sources() {
        if s.package_base.is_none() {
            s.package_base = base.clone();
        }
        sources.push(s);
    }
    // The same manifest address twice is asked once; the first entry keeps its mirror base.
    let mut unique: Vec<SourceSpec> = Vec::new();
    for s in sources {
        if !unique.iter().any(|u| u.manifest_url == s.manifest_url) {
            unique.push(s);
        }
    }
    let trust = crate::release::update_trust();
    if unique.is_empty() {
        return Err(Coded::new(Code::AppUpdateNoSource));
    }
    if trust.enforced() {
        for s in &unique {
            // Pages intentionally carries metadata only. A source that names it as a package base would put binaries on
            // Pages, which this channel never does.
            if s.package_base.as_deref().is_some_and(|b| b.contains("plinth.sc117.org")) {
                return Err(Coded::new(Code::AppUpdateOther).with("detail", "Pages serves metadata only; set update_package_base to a package mirror"));
            }
        }
    }
    Ok(Channel { sources: unique, trust })
}

/// One fetched and accepted manifest, plus the source that served it.
#[derive(Debug, Clone)]
pub struct Verified {
    pub accepted: Accepted,
    /// The exact bytes that were signed (UTF-8 text), kept so a pending package can be re-verified at the next start.
    pub body: String,
    pub signature: Option<String>,
    pub source: SourceSpec,
    pub package_base: Option<String>,
}

impl Verified {
    /// The manifest as JSON, with the platform URLs unchanged (the signed form).
    pub fn raw_json(&self) -> Result<Value, Coded> {
        serde_json::from_str(&self.body).map_err(|e| Coded::new(Code::AppUpdateOther).with("detail", format!("the verified manifest no longer parses: {e}")))
    }

    /// The manifest the Windows updater restores from: the signed bytes with the package URL rewritten through the
    /// configured mirror base, if any. The signature over the package is untouched, so the plugin still verifies it.
    pub fn windows_json(&self, repo: &str) -> Result<Value, Coded> {
        let mut v = self.raw_json()?;
        let Some(url) = v.pointer("/platforms/windows-x86_64/url").and_then(Value::as_str).map(str::to_string) else {
            return Ok(v);
        };
        if let Some(base) = self.package_base.as_deref() {
            let rewritten = trust::mirror_package_url(&url, base, repo)
                .map_err(|e| Coded::new(Code::AppUpdateOther).with("detail", format!("the package address cannot be mirrored: {e}")))?;
            v["platforms"]["windows-x86_64"]["url"] = json!(rewritten);
        }
        Ok(v)
    }

    pub fn signed(&self) -> bool {
        self.accepted.signed
    }

    pub fn manifest(&self) -> &Manifest {
        &self.accepted.manifest
    }

    pub fn verdict(&self) -> Verdict {
        self.accepted.verdict
    }

    pub fn state(&self) -> &AcceptedState {
        &self.accepted.state
    }
}

/// Why one source did not produce a usable manifest.
#[derive(Debug, Clone)]
enum AttemptError {
    /// The manifest or its signature could not be fetched (timeout, TLS, 404, a 5xx, a body that is not a manifest).
    Network(String),
    Gate(GateError),
}

impl AttemptError {
    fn detail(&self) -> String {
        match self {
            Self::Network(e) => e.clone(),
            Self::Gate(e) => e.to_string(),
        }
    }
}

/// The result of one attempt, as the log and the card report it.
#[derive(Debug, Clone)]
struct Attempt {
    label: String,
    error: AttemptError,
}

/// Fetch through the ordered sources and return the first manifest that passes the signature and gate.
pub async fn fetch(app: &App, h: &AppHandle, channel: &Channel) -> Result<Verified, Coded> {
    let installed = h.package_info().version.to_string();
    let last = load_state(app);
    let now = now_unix();
    let mut failures: Vec<Attempt> = Vec::new();
    for source in &channel.sources {
        let result = fetch_one(app, source, &channel.trust, &installed, last.as_ref(), now).await;
        match result {
            Ok(v) => {
                if failures.is_empty() {
                    app.log(h, "info", "update", format!("The update manifest came from {} ({})", source.label, source.manifest_url));
                } else {
                    let tried: Vec<&str> = failures.iter().map(|f| f.label.as_str()).collect();
                    app.log(h, "warn", "update", format!("The update manifest came from {} after {} did not answer with a usable one", source.label, tried.join(", ")));
                }
                if let Err(e) = save_state(app, v.state()) {
                    app.log(h, "warn", "update", format!("The accepted manifest could not be recorded: {e}"));
                }
                return Ok(v);
            }
            Err(e) => {
                let fatal = matches!(e, AttemptError::Gate(ref g) if !g.retry_next());
                app.log(h, "warn", "update", format!("Update source {} did not yield a usable manifest: {}", source.label, e.detail()));
                failures.push(Attempt { label: source.label.clone(), error: e });
                if fatal {
                    break;
                }
            }
        }
    }
    Err(walk_error(&failures, &channel.sources))
}

async fn fetch_one(
    app: &App,
    source: &SourceSpec,
    trust: &Trust,
    installed: &str,
    last: Option<&AcceptedState>,
    now: i64,
) -> Result<Verified, AttemptError> {
    let body = fetch_bytes(app, &source.manifest_url, MAX_MANIFEST).await.map_err(AttemptError::Network)?;
    let signature = if trust.enforced() {
        match fetch_signature(app, &source.signature_url()).await {
            Ok(Some(s)) => Some(s),
            // No signature file: an old mirror, skipped to the next source (the gate reports it if every source is like
            // this). A signature that is served but does not verify is fatal below.
            Ok(None) => None,
            Err(e) => return Err(AttemptError::Network(e)),
        }
    } else {
        None
    };
    let accepted = trust::gate_bytes(&body, signature.as_deref(), trust, installed, last, now).map_err(AttemptError::Gate)?;
    let text = String::from_utf8(body).map_err(|e| AttemptError::Gate(GateError::Manifest(format!("the manifest is not UTF-8: {e}"))))?;
    let base = source.package_base.clone();
    Ok(Verified { accepted, body: text, signature, source: source.clone(), package_base: base })
}

/// A successful body, capped. A 404/5xx/timeout is a plain network failure; the next source is asked.
async fn fetch_bytes(app: &App, url: &str, cap: usize) -> Result<Vec<u8>, String> {
    if !super::urlcheck::https_or_loopback_http(url) {
        return Err(format!("{url} is not https"));
    }
    let c = client(app)?;
    let resp = c.get(url).send().await.map_err(|e| format!("{url}: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("{url} answered {}", resp.status()));
    }
    if resp.content_length().is_some_and(|n| n > cap as u64) {
        return Err(format!("{url} is larger than the {cap}-byte manifest cap"));
    }
    let bytes = resp.bytes().await.map_err(|e| format!("{url}: {e}"))?;
    if bytes.len() > cap {
        return Err(format!("{url} is larger than the {cap}-byte manifest cap"));
    }
    Ok(bytes.to_vec())
}

/// The detached signature: `None` on 404 (a source that predates the signed channel), an error on anything else.
async fn fetch_signature(app: &App, url: &str) -> Result<Option<String>, String> {
    let c = client(app)?;
    let resp = c.get(url).send().await.map_err(|e| format!("{url}: {e}"))?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !resp.status().is_success() {
        return Err(format!("{url} answered {}", resp.status()));
    }
    if resp.content_length().is_some_and(|n| n > 16 * 1024) {
        return Err(format!("{url} is larger than a signature"));
    }
    let bytes = resp.bytes().await.map_err(|e| format!("{url}: {e}"))?;
    if bytes.len() > 16 * 1024 {
        return Err(format!("{url} is larger than a signature"));
    }
    String::from_utf8(bytes.to_vec()).map(Some).map_err(|e| format!("{url}: the signature is not UTF-8: {e}"))
}

/// The HTTP client: the settings proxy when one is set (otherwise the system proxy), https-only redirects, and the
/// per-source timeout.
fn client(app: &App) -> Result<reqwest::Client, String> {
    let mut b = reqwest::Client::builder()
        .timeout(Duration::from_secs(SOURCE_TIMEOUT_SECS))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.url().scheme() == "https" && attempt.previous().len() < 8 {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }));
    match super::errors::parse_proxy(&app.settings().proxy, Code::AppUpdateProxyBad) {
        Ok(Some(p)) => b = b.proxy(reqwest::Proxy::all(p).map_err(|e| e.to_string())?),
        Ok(None) => {}
        Err(e) => return Err(coded_string(&e)),
    }
    b.build().map_err(|e| e.to_string())
}

/// The error the card shows after every source failed. A bad signature wins over a stale mirror, which wins over "the
/// network was down"; the detail names every source so a China user can see which mirror was tried.
fn walk_error(failures: &[Attempt], sources: &[SourceSpec]) -> Coded {
    let tried = if failures.is_empty() {
        sources.iter().map(|s| s.label.as_str()).collect::<Vec<_>>().join(", ")
    } else {
        failures.iter().map(|f| format!("{}: {}", f.label, f.error.detail())).collect::<Vec<_>>().join("; ")
    };
    let gate_failures: Vec<(String, GateError)> = failures
        .iter()
        .filter_map(|f| match &f.error {
            AttemptError::Gate(g) => Some((f.label.clone(), g.clone())),
            AttemptError::Network(_) => None,
        })
        .collect();
    if !gate_failures.is_empty() {
        let chosen = final_error(gate_failures);
        let code = chosen.code();
        return Coded::new(code).with("detail", tried);
    }
    Coded::new(Code::AppUpdateUnreachable).with("detail", tried)
}

// ---- the last accepted manifest ------------------------------------------------------------------------------------

fn state_path(app: &App) -> PathBuf {
    app.ui_path.parent().map(|p| p.to_path_buf()).unwrap_or_default().join("updates").join("manifest-state.json")
}

/// The record of the newest manifest this client accepted. Unreadable or missing is simply "none".
pub fn load_state(app: &App) -> Option<AcceptedState> {
    let text = std::fs::read_to_string(state_path(app)).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    AcceptedState::from_json(&v)
}

/// Keep the newest `{version, pub_date}` so a later start can recognise a replayed manifest.
pub fn save_state(app: &App, state: &AcceptedState) -> std::io::Result<()> {
    let path = state_path(app);
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let text = serde_json::to_vec_pretty(&state.to_json()).unwrap_or_default();
    std::fs::write(path, text)
}

/// Whether the signed channel is enabled for this build (for the card's honesty line).
pub fn signed_channel() -> bool {
    crate::release::update_trust().enforced()
}

/// The time the last check ran, in the same form the Windows card keeps.
pub fn stamp_check(app: &App) {
    let mut ui = app.ui.lock().unwrap();
    ui["update_last_check_ms"] = json!(now_ms());
}
