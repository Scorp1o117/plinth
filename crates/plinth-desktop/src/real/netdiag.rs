//! First-run network detection and the Settings "network check" (0.1.8 network UX, P0-D).
//!
//! One command, one report: `network_diagnose` probes every source Plinth would use — the model endpoints and
//! ModelScope bases, GitHub and the configured mirrors, and the app-update addresses — with a short timeout, in
//! parallel, and answers the same rows the settings screen lists. The rule that turns the rows into a suggested
//! order lives in `plinth_runtime::netdiag` (pure, tested from fixtures); this module only performs the requests.
//!
//! Three properties the command keeps:
//!
//! * **It never fails.** A timeout, a refused connection, a 404 or a throttled host is a row with a state, not an
//!   error: the report always answers, so the caller can always show something.
//! * **It changes nothing.** The suggestion is data; the settings are written only when the person clicks "use the
//!   suggested order", through the ordinary `settings_set` path.
//! * **It decides nothing from the interface language, the locale or the clock.** Only a real answer makes a source
//!   usable, and the default order stays the default order, so an international PC is told "nothing to change".
//!
//! The probes read at most a couple of kilobytes of each answer (a captive portal or an HTML error page then shows
//! as a wrong address, not as a working source), never send a token, and print URLs without userinfo or query.

use super::state::{now_ms, App};
use crate::release;
use plinth_runtime::{
    download::{
        remote::redact_url_shape,
        source::{SourceKind, DEFAULT_MODELSCOPE_ENDPOINTS},
    },
    netdiag::{
        self, hf_probe_url, model_probe_url, ProbeReport, ProbeState, SourceGroup, SourceProbe, MAX_PROBES,
        MAX_PROBE_TIMEOUT_MS, MIN_PROBE_TIMEOUT_MS,
    },
    settings::Settings,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tauri::State;

type A<'a> = State<'a, Arc<App>>;
type R<T> = Result<T, String>;

/// What one probe should see in the answer besides a usable status.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Expect {
    /// Any 2xx is a working source.
    Any,
    /// The answer must look like the JSON object the address promises (the updater manifest).
    Json,
}

struct Target {
    group: SourceGroup,
    kind: Option<SourceKind>,
    name: String,
    url: String,
    expect: Expect,
}

/// The host a row is named by (a configured base may carry a path, which the row shows in its URL instead).
fn host_label(url: &str) -> String {
    reqwest::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_else(|| url.to_string())
}

/// Every source this build would use, in the order the screen lists them. Nothing here reads a locale: the list is
/// exactly what `settings.json` says (plus the official ModelScope base when none was configured, which is what a
/// ModelScope order would use anyway).
fn targets(app: &App, groups: Option<&[SourceGroup]>) -> Vec<Target> {
    let s = app.settings();
    let mut out: Vec<Target> = Vec::new();
    let want = |g: SourceGroup| groups.map(|list| list.contains(&g)).unwrap_or(true);

    if want(SourceGroup::Model) {
        for base in &s.endpoints {
            out.push(Target {
                group: SourceGroup::Model,
                kind: Some(SourceKind::HuggingFace),
                name: host_label(base),
                url: hf_probe_url(base),
                expect: Expect::Any,
            });
        }
        let ms: Vec<String> = if s.modelscope_endpoints.is_empty() {
            DEFAULT_MODELSCOPE_ENDPOINTS.iter().map(|s| s.to_string()).collect()
        } else {
            s.modelscope_endpoints.clone()
        };
        for base in ms {
            out.push(Target {
                group: SourceGroup::Model,
                kind: Some(SourceKind::ModelScope),
                name: host_label(&base),
                url: model_probe_url(SourceKind::ModelScope, &base),
                expect: Expect::Any,
            });
        }
    }

    if want(SourceGroup::Engine) {
        if let Some(repo) = release::repo() {
            out.push(Target {
                group: SourceGroup::Engine,
                kind: None,
                name: "api.github.com".into(),
                url: netdiag::github_api_probe_url(repo),
                expect: Expect::Any,
            });
            let release_page = netdiag::github_release_probe_url(repo);
            out.push(Target {
                group: SourceGroup::Engine,
                kind: None,
                name: "github.com".into(),
                url: release_page.clone(),
                expect: Expect::Any,
            });
            // `PLINTH_NO_MIRROR` is the same switch the engine installer honours: with it set, no mirror is used,
            // so none is probed either.
            if std::env::var_os("PLINTH_NO_MIRROR").is_none() {
                for mirror in &s.github_mirrors {
                    out.push(Target {
                        group: SourceGroup::Engine,
                        kind: None,
                        name: host_label(mirror),
                        url: netdiag::mirror_probe_url(mirror, &release_page),
                        expect: Expect::Any,
                    });
                }
            }
        }
    }

    if want(SourceGroup::Update) {
        // The ordered manifest channel of 0.1.8 P0-A: the legacy `update_endpoint` when set, the person's mirrors, the
        // GitHub release asset and the signed copy on Pages. Each is probed where it is read from, so a row is the
        // source the updater would actually try first. A manifest that is not JSON (a captive portal, an HTML error
        // page) is a reachable host with a wrong answer, not a working source.
        if let Ok(ch) = super::updchannel::channel(app) {
            for s in &ch.sources {
                out.push(Target {
                    group: SourceGroup::Update,
                    kind: None,
                    name: host_label(&s.manifest_url),
                    url: s.manifest_url.clone(),
                    expect: Expect::Json,
                });
            }
        }
    }

    out.truncate(MAX_PROBES);
    out
}

/// How a failed request reads: a timeout, a refused connection, a TLS failure and the rest are told apart because the
/// advice differs (wait and retry vs. fix the address vs. a proxy that answers but is misconfigured).
fn failed_state(e: &reqwest::Error) -> ProbeState {
    // `Blocked` covers every "no answer at all": a timeout, a refused or reset connection, a DNS failure, a TLS
    // handshake a middlebox interfered with. The UI's advice is the same for all of them, and none of them is a
    // statement about the source itself.
    let _ = e;
    ProbeState::Blocked
}

fn state_for_status(status: u16, body: &[u8], expect: Expect) -> ProbeState {
    match status {
        200..=299 => {
            if expect == Expect::Json {
                let text = String::from_utf8_lossy(body);
                let trimmed = text.trim_start_matches(['\u{feff}', ' ', '\n', '\r', '\t']);
                if trimmed.starts_with('{') {
                    ProbeState::Ok
                } else {
                    // A captive portal or an HTML error page with a 200 is a reachable host that is not serving the
                    // manifest: the person has to look at the address, not at the network.
                    ProbeState::WrongAddress
                }
            } else {
                ProbeState::Ok
            }
        }
        401 | 403 => ProbeState::NeedsToken,
        404 | 410 => ProbeState::WrongAddress,
        429 => ProbeState::Throttled,
        400..=499 => ProbeState::WrongAddress,
        500..=599 => ProbeState::ServerError,
        _ => ProbeState::WrongAddress,
    }
}

/// Read at most `limit` bytes of an answer: enough to recognize a manifest, too little to download a page or a file.
async fn peek(mut resp: reqwest::Response, limit: usize) -> Vec<u8> {
    let mut body: Vec<u8> = Vec::new();
    while body.len() < limit {
        match resp.chunk().await {
            Ok(Some(chunk)) => {
                body.extend_from_slice(&chunk);
                if chunk.is_empty() {
                    break;
                }
            }
            _ => break,
        }
    }
    body
}

async fn probe(client: &reqwest::Client, t: &Target, timeout: Duration) -> SourceProbe {
    let start = Instant::now();
    let shown = redact_url_shape(&t.url);
    let mut row = SourceProbe {
        group: t.group,
        kind: t.kind,
        name: t.name.clone(),
        url: shown,
        method: "GET".into(),
        state: ProbeState::Blocked,
        http_status: None,
        elapsed_ms: 0,
        fallback: false,
    };
    match client.get(t.url.clone()).timeout(timeout).send().await {
        Ok(resp) => {
            let status = resp.status().as_u16();
            let body = peek(resp, 2048).await;
            row.state = state_for_status(status, &body, t.expect);
            row.http_status = Some(status);
        }
        Err(e) => {
            row.state = failed_state(&e);
        }
    }
    row.elapsed_ms = start.elapsed().as_millis().min(u64::MAX as u128) as u64;
    row
}

/// The client of a check: the person's proxy when one is set (the system proxy otherwise), short timeouts, no token,
/// and redirects followed up to five hops (a release download answers with two).
fn client(s: &Settings, timeout: Duration) -> Result<reqwest::Client, String> {
    let mut builder = reqwest::Client::builder()
        .user_agent(concat!("Plinth/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(timeout)
        .redirect(reqwest::redirect::Policy::limited(5));
    if let Some(p) = &s.proxy {
        builder = builder.proxy(reqwest::Proxy::all(p).map_err(|e| format!("proxy {p}: {e}"))?);
    }
    builder.build().map_err(|e| e.to_string())
}

#[derive(Deserialize, Default)]
pub struct DiagnoseReq {
    /// How long one source may take. Clamped to [`MIN_PROBE_TIMEOUT_MS`]..=[`MAX_PROBE_TIMEOUT_MS`]; the first-run
    /// check asks for less than the settings page does.
    #[serde(default)]
    timeout_ms: Option<u64>,
    /// `model`, `engine`, `update`: only these groups. All of them when absent.
    #[serde(default)]
    groups: Option<Vec<SourceGroup>>,
}

/// Probe every source and answer the rows plus the suggested order. Never fails: an unreachable source is a row.
#[tauri::command]
pub async fn network_diagnose(h: tauri::AppHandle, app: A<'_>, req: Option<DiagnoseReq>) -> R<Value> {
    let req = req.unwrap_or_default();
    let s = app.settings();
    let timeout = Duration::from_millis(
        req.timeout_ms.unwrap_or(netdiag::DEFAULT_PROBE_TIMEOUT_MS).clamp(MIN_PROBE_TIMEOUT_MS, MAX_PROBE_TIMEOUT_MS),
    );
    let targets = targets(app.inner(), req.groups.as_deref());
    let started = now_ms();
    let probes: Vec<SourceProbe> = match client(&s, timeout) {
        Ok(c) => {
            let all: Vec<_> = targets.iter().map(|t| probe(&c, t, timeout)).collect();
            futures_util::future::join_all(all).await
        }
        Err(message) => {
            // The proxy setting itself cannot be used (a malformed address): every source is "blocked", and the
            // message names the setting, which is what the person has to fix.
            app.log(&h, "warn", "netdiag", format!("the proxy setting could not be used: {message}"));
            targets
                .iter()
                .map(|t| SourceProbe {
                    group: t.group,
                    kind: t.kind,
                    name: t.name.clone(),
                    url: redact_url_shape(&t.url),
                    method: "GET".into(),
                    state: ProbeState::Blocked,
                    http_status: None,
                    elapsed_ms: 0,
                    fallback: false,
                })
                .collect()
        }
    };
    let recommendation = netdiag::recommend(&s, &probes);
    let report = ProbeReport {
        checked_at_ms: started,
        timeout_ms: timeout.as_millis() as u64,
        probes,
        recommendation,
    };
    let value = serde_json::to_value(&report).map_err(|e| e.to_string())?;
    Ok(json!({ "report": value, "network_source": s.network_source }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_2xx_is_ok_only_when_the_manifest_shape_is_there() {
        assert_eq!(state_for_status(200, b"{}", Expect::Json), ProbeState::Ok);
        assert_eq!(state_for_status(200, b"  \n{\"version\":\"0.1.8\"}", Expect::Json), ProbeState::Ok);
        assert_eq!(state_for_status(200, b"<html>captive portal</html>", Expect::Json), ProbeState::WrongAddress);
        assert_eq!(state_for_status(200, b"", Expect::Json), ProbeState::WrongAddress);
        assert_eq!(state_for_status(200, b"<html>page</html>", Expect::Any), ProbeState::Ok);
    }

    #[test]
    fn statuses_are_read_the_way_the_advice_differs() {
        assert_eq!(state_for_status(204, b"", Expect::Any), ProbeState::Ok);
        assert_eq!(state_for_status(401, b"", Expect::Any), ProbeState::NeedsToken);
        assert_eq!(state_for_status(403, b"", Expect::Any), ProbeState::NeedsToken);
        assert_eq!(state_for_status(404, b"", Expect::Any), ProbeState::WrongAddress);
        assert_eq!(state_for_status(429, b"", Expect::Any), ProbeState::Throttled);
        assert_eq!(state_for_status(451, b"", Expect::Any), ProbeState::WrongAddress);
        assert_eq!(state_for_status(503, b"", Expect::Any), ProbeState::ServerError);
    }

    #[test]
    fn a_row_is_named_by_its_host_and_never_shows_userinfo_or_a_query() {
        assert_eq!(host_label("https://hf-mirror.com/api/models?limit=1"), "hf-mirror.com");
        assert_eq!(host_label("http://127.0.0.1:8123"), "127.0.0.1");
        assert_eq!(host_label("not a url"), "not a url");
        let shown = redact_url_shape("https://user:pass@mirror.example/some/path?token=secret");
        assert!(!shown.contains("user"), "{shown}");
        assert!(!shown.contains("secret"), "{shown}");
        assert!(shown.contains("mirror.example"), "{shown}");
    }
}
