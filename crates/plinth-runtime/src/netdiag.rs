//! Which network sources this PC can reach, and the order Plinth should try them in.
//!
//! Plinth reaches three unrelated kinds of source, and a network that blocks one usually leaves the others alone:
//!
//! * **model** sources — the Hugging Face endpoints (`endpoints`, `hf-mirror.com` first by default) and the
//!   ModelScope bases (`modelscope_endpoints`), which a download walks in the order [`SourceOrder`] names;
//! * **engine** sources — `github.com` release assets and `api.github.com` digests, plus the user's
//!   `github_mirrors` (`<mirror>/<official url>`);
//! * **update** sources — the `latest.json` manifest of Plinth's own release, its release page, and the
//!   download page on GitHub Pages (`site/CNAME`).
//!
//! This module is the part that is testable without a network: the shape of one probe, the shape of a report
//! (which is what a fixture in the tests is), and [`recommend`], the pure rule that turns a report and the
//! current [`Settings`] into a *suggestion*. Nothing here probes anything — `plinth-desktop`'s
//! `real/netdiag.rs` issues the requests — and nothing here saves anything: a suggestion is applied only when
//! the person asks for it ([`apply`]), so an explicit order or a mirror is never replaced behind their back.
//!
//! Three rules the recommendation keeps:
//!
//! 1. **No region guessing.** The interface language decides no network default. A source is "usable" only
//!    because a request to it answered.
//! 2. **No forced mirror.** A suggestion reorders what is already configured; it never adds a mirror and never
//!    turns one on. The defaults stay the defaults, so an international PC keeps working without touching this.
//! 3. **No silent switch.** A suggestion is a comparison (`changed`) and a button. [`apply`] is the only thing
//!    that writes, it marks the result as [`NetworkSource::Detected`], and any later hand edit marks it
//!    [`NetworkSource::Manual`] — the person's choice wins over any later suggestion.

use serde::{Deserialize, Serialize};

use crate::download::source::{SourceKind, SourceOrder, DEFAULT_MODELSCOPE_ENDPOINTS};
use crate::settings::Settings;

/// The time a probe of one source may take, when the caller does not ask for another (milliseconds).
pub const DEFAULT_PROBE_TIMEOUT_MS: u64 = 4000;
/// The shortest timeout a caller may ask for: below this a working but slow source reads as blocked.
pub const MIN_PROBE_TIMEOUT_MS: u64 = 800;
/// The longest timeout worth waiting for on a screen the person is looking at.
pub const MAX_PROBE_TIMEOUT_MS: u64 = 15000;
/// How many probes one report may carry, so a runaway list cannot turn the screen into a stall.
pub const MAX_PROBES: usize = 64;

/// The part of Plinth a source serves. The settings screen groups its rows by this.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceGroup {
    /// Hugging Face endpoints and ModelScope bases.
    Model,
    /// GitHub release assets, the GitHub API and the configured mirrors.
    Engine,
    /// `latest.json`, the release page and the Pages download page.
    Update,
}

impl SourceGroup {
    pub fn as_str(&self) -> &'static str {
        match self {
            SourceGroup::Model => "model",
            SourceGroup::Engine => "engine",
            SourceGroup::Update => "update",
        }
    }
}

/// How one probe ended. The UI words each word in its own language; the `detail` of a row is a code like this,
/// never a sentence, so nothing here needs translating.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeState {
    /// A usable answer (2xx).
    Ok,
    /// No answer at all: a connect error, a reset, a TLS failure or the timeout.
    Blocked,
    /// The address answered but not with the shape this source needs (a 404, a wrong path).
    WrongAddress,
    /// Too many requests (429): reachable, but not usable right now.
    Throttled,
    /// The host answered and wants a token (401/403).
    NeedsToken,
    /// The host answered with a server error (5xx).
    ServerError,
    /// Not probed (a group the caller did not ask for, or nothing configured).
    Skipped,
}

impl ProbeState {
    /// Whether the source can serve what Plinth needs from it right now.
    pub fn usable(&self) -> bool {
        matches!(self, ProbeState::Ok | ProbeState::NeedsToken)
    }

    /// Whether the host answered at all, whatever it said. A reachable source that answered badly is a
    /// different thing for the person to fix than a network that refuses to carry the request.
    pub fn reachable(&self) -> bool {
        !matches!(self, ProbeState::Blocked | ProbeState::Skipped)
    }

    /// The word the report and the UI use.
    pub fn as_str(&self) -> &'static str {
        match self {
            ProbeState::Ok => "ok",
            ProbeState::Blocked => "blocked",
            ProbeState::WrongAddress => "wrong_address",
            ProbeState::Throttled => "throttled",
            ProbeState::NeedsToken => "needs_token",
            ProbeState::ServerError => "server_error",
            ProbeState::Skipped => "skipped",
        }
    }
}

/// One source, as it was probed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceProbe {
    /// Which journey this source serves.
    pub group: SourceGroup,
    /// Which registry a model source belongs to; `None` for engine and update sources.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<SourceKind>,
    /// The base or host the row is named by (`hf-mirror.com`, `gh-proxy.com`, `api.github.com`).
    pub name: String,
    /// The address actually requested, without userinfo or query (a token or a signed query never appears).
    pub url: String,
    /// The request method (`GET` or `HEAD`).
    #[serde(default = "default_method")]
    pub method: String,
    pub state: ProbeState,
    /// The HTTP status, when the host answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    /// How long the request took, in milliseconds.
    #[serde(default)]
    pub elapsed_ms: u64,
    /// Whether this address is a manual/offline path rather than a channel Plinth uses by itself (the download
    /// page, which carries the installer but is not an update source). A reachable fallback never makes its group
    /// "usable" on its own: it is what the manual buttons below a failed check point at.
    #[serde(default)]
    pub fallback: bool,
}

fn default_method() -> String {
    "GET".to_string()
}

impl SourceProbe {
    pub fn new(group: SourceGroup, name: impl Into<String>, url: impl Into<String>, state: ProbeState) -> SourceProbe {
        SourceProbe {
            group,
            kind: None,
            name: name.into(),
            url: url.into(),
            method: default_method(),
            state,
            http_status: None,
            elapsed_ms: 0,
            fallback: false,
        }
    }


    pub fn with_kind(mut self, kind: SourceKind) -> SourceProbe {
        self.kind = Some(kind);
        self
    }

    pub fn with_status(mut self, status: u16, elapsed_ms: u64) -> SourceProbe {
        self.http_status = Some(status);
        self.elapsed_ms = elapsed_ms;
        self
    }
}

/// A manual/offline path the person still has when a group is unusable. The UI has one button per id, so no
/// dead end exists: everything Plinth needs can also arrive as a file the person brings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NextAction {
    /// Import a model folder from this disk (the library import that already exists).
    ImportModel,
    /// Copy the official address so the file can be fetched with any tool and imported afterwards.
    CopyLink,
    /// Install an engine build from a file the person obtained elsewhere (`engine import`).
    EngineImport,
    /// Download the installer by hand from the release page or the site, then run it.
    ManualUpdate,
}

impl NextAction {
    pub fn as_str(&self) -> &'static str {
        match self {
            NextAction::ImportModel => "import_model",
            NextAction::CopyLink => "copy_link",
            NextAction::EngineImport => "engine_import",
            NextAction::ManualUpdate => "manual_update",
        }
    }
}

/// The order a report suggests, as the settings patch that would carry it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recommendation {
    /// The suggested `source_order`.
    pub source_order: SourceOrder,
    /// The suggested `endpoints` (every configured base, usable ones first).
    pub endpoints: Vec<String>,
    /// The suggested `modelscope_endpoints` (the official base when none was configured).
    pub modelscope_endpoints: Vec<String>,
    /// The suggested `github_mirrors` (every configured mirror, usable ones first; never added or removed).
    pub github_mirrors: Vec<String>,
    /// Whether the suggestion differs from the settings it was made against. `false` is "your order is right".
    pub changed: bool,
    /// A model source is usable.
    pub models_ok: bool,
    /// An engine source is usable.
    pub engines_ok: bool,
    /// The app update source is usable.
    pub update_ok: bool,
    /// The official GitHub API answered (the engine checksum channel of the update path).
    pub github_api_ok: bool,
    /// No source of any group is usable: the manual paths are the way.
    pub offline: bool,
    /// The manual/offline buttons this result offers, in order.
    pub next: Vec<NextAction>,
}

impl Recommendation {
    /// The settings patch the "use the suggested order" button sends. It is the whole of what [`apply`] writes,
    /// so the person sees the same numbers before and after.
    pub fn patch(&self) -> serde_json::Value {
        serde_json::json!({
            "source_order": self.source_order.as_str(),
            "endpoints": self.endpoints,
            "modelscope_endpoints": self.modelscope_endpoints,
            "github_mirrors": self.github_mirrors,
            "network_source": NetworkSource::Detected,
        })
    }
}

/// One diagnostic run: what was probed and what the rule makes of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeReport {
    /// When the run started (milliseconds since the Unix epoch).
    pub checked_at_ms: u64,
    /// The timeout every probe was given.
    pub timeout_ms: u64,
    pub probes: Vec<SourceProbe>,
    pub recommendation: Recommendation,
}

/// Where the source order in `settings.json` came from. Persisted so the screen can say so and so a later
/// suggestion cannot be mistaken for the person's own choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum NetworkSource {
    /// The defaults of the build (nothing has been chosen yet).
    #[default]
    Default,
    /// The person applied a network check's suggested order.
    Detected,
    /// The person typed or reordered the lists by hand.
    Manual,
}

impl NetworkSource {
    pub fn as_str(&self) -> &'static str {
        match self {
            NetworkSource::Default => "default",
            NetworkSource::Detected => "detected",
            NetworkSource::Manual => "manual",
        }
    }

    /// The word back into a value; `Default` for anything unrecognised (a hand-edited file).
    pub fn parse(s: &str) -> NetworkSource {
        match s.trim() {
            "detected" => NetworkSource::Detected,
            "manual" => NetworkSource::Manual,
            _ => NetworkSource::Default,
        }
    }
}

// ------------------------------------------------------------------------------------------
// The addresses of one probe. Kept here so the shapes are tested without a network and the caller
// only decides which sources exist.

/// The Hugging Face API address a model source is probed with: the same `GET /api/models` call search
/// uses, so a 200 says "search and listing work", not only "the host is up".
pub fn hf_probe_url(base: &str) -> String {
    format!("{}/api/models?limit=1", base.trim_end_matches('/'))
}

/// The ModelScope address a base is probed with. The listing API needs a repository id, so the base
/// itself is asked (a 2xx says the host answers; a download failure is reported where it happens).
pub fn modelscope_probe_url(base: &str) -> String {
    let base = base.trim_end_matches('/');
    if base.is_empty() {
        "/".to_string()
    } else {
        format!("{base}/")
    }
}

/// One model source's probe address, per registry.
pub fn model_probe_url(kind: SourceKind, base: &str) -> String {
    match kind {
        SourceKind::HuggingFace => hf_probe_url(base),
        SourceKind::ModelScope => modelscope_probe_url(base),
    }
}

/// The GitHub API address of a repository (engine versions and digests).
pub fn github_api_probe_url(repo: &str) -> String {
    format!("https://api.github.com/repos/{}/releases/latest", repo.trim_matches('/'))
}

/// The GitHub release page of a repository, which is also where the app's installer lives.
pub fn github_release_probe_url(repo: &str) -> String {
    format!("https://github.com/{}/releases/latest", repo.trim_matches('/'))
}

/// A mirror's address for an official URL: `<mirror>/<official url>` is the shape every gh-proxy style
/// mirror understands, and the shape Plinth's engine downloads already use.
pub fn mirror_probe_url(mirror: &str, official: &str) -> String {
    format!("{}/{}", mirror.trim_end_matches('/'), official.trim_start_matches('/'))
}

// ------------------------------------------------------------------------------------------
// The rule.

/// Whether a row was probed at `base` itself (not at a host that merely starts with the same characters: the path
/// after the base has to begin at a separator).
fn at_base(p: &SourceProbe, base: &str) -> bool {
    let base = base.trim_end_matches('/');
    p.url == base || p.name == base || p.url.starts_with(&format!("{base}/"))
}

/// A source of `group` (and, for model sources, of `kind`) probed at `base`, if it is usable.
fn usable(probes: &[SourceProbe], group: SourceGroup, kind: Option<SourceKind>, base: &str) -> bool {
    probes.iter().any(|p| p.group == group && (kind.is_none() || p.kind == kind) && at_base(p, base) && p.state.usable())
}

fn any_usable(probes: &[SourceProbe], group: SourceGroup) -> bool {
    probes.iter().any(|p| p.group == group && p.state.usable())
}

/// Every configured base whose probe is usable, in the configured order, then the rest in their configured
/// order. A base with no probe at all counts as usable: nothing was learned against it, so it keeps its place
/// rather than being demoted on ignorance.
fn usable_first(bases: &[String], probes: &[SourceProbe], group: SourceGroup, kind: Option<SourceKind>) -> Vec<String> {
    let mut ok: Vec<String> = Vec::new();
    let mut rest: Vec<String> = Vec::new();
    for base in bases {
        if probes.iter().any(|p| p.group == group && (kind.is_none() || p.kind == kind) && at_base(p, base)) {
            if usable(probes, group, kind, base) {
                ok.push(base.clone());
            } else {
                rest.push(base.clone());
            }
        } else {
            ok.push(base.clone());
        }
    }
    ok.extend(rest);
    ok
}

/// What to suggest, given the settings a run was made against and the probes it collected.
///
/// The rule, in words:
///
/// * A group that answered through at least one source keeps the person's order (only unusable bases move to
///   the end of their group's list).
/// * Model sources: with Hugging Face unusable and ModelScope usable, a Hugging-Face-only order becomes
///   `modelscope_first`; the reverse order is never narrowed to one source. With both usable, the chosen order
///   stays exactly as chosen.
/// * `github_mirrors` are reordered, never added, never removed: a mirror that timed out can still be the one
///   that works five minutes later, and dropping the person's entry is not this rule's business.
/// * Nothing usable at all is `offline`, which fills `next` with the manual paths.
pub fn recommend(settings: &Settings, probes: &[SourceProbe]) -> Recommendation {
    let hf_bases = settings.endpoints.clone();
    let ms_bases: Vec<String> = if settings.modelscope_endpoints.is_empty() {
        DEFAULT_MODELSCOPE_ENDPOINTS.iter().map(|s| s.to_string()).collect()
    } else {
        settings.modelscope_endpoints.clone()
    };
    let hf_ok = hf_bases.iter().any(|b| usable(probes, SourceGroup::Model, Some(SourceKind::HuggingFace), b));
    let ms_ok = ms_bases.iter().any(|b| usable(probes, SourceGroup::Model, Some(SourceKind::ModelScope), b));

    let source_order = match (hf_ok, ms_ok) {
        // Both registries work: whatever the person chose is the right order.
        (true, true) => settings.source_order,
        // Only ModelScope answers: a Hugging-Face-only order cannot download anything.
        (false, true) => match settings.source_order {
            SourceOrder::HuggingFaceOnly | SourceOrder::HuggingFaceFirst => SourceOrder::ModelScopeFirst,
            other => other,
        },
        // Only Hugging Face answers: a ModelScope-only order cannot download anything.
        (true, false) => match settings.source_order {
            SourceOrder::ModelScopeOnly => SourceOrder::HuggingFaceOnly,
            other => other,
        },
        // Nothing was learned: keep what the person chose.
        (false, false) => settings.source_order,
    };

    let endpoints = usable_first(&hf_bases, probes, SourceGroup::Model, Some(SourceKind::HuggingFace));
    // A ModelScope base is only suggested when an order needs one. With the default Hugging-Face-only order an empty
    // list stays empty: adding the official base to it would look like the check turned ModelScope on by itself.
    let modelscope_endpoints = if settings.source_order.needs_modelscope() || source_order.needs_modelscope() {
        usable_first(&ms_bases, probes, SourceGroup::Model, Some(SourceKind::ModelScope))
    } else {
        settings.modelscope_endpoints.clone()
    };
    let github_mirrors = usable_first(&settings.github_mirrors, probes, SourceGroup::Engine, None);

    let models_ok = hf_ok || ms_ok;
    let engines_ok = any_usable(probes, SourceGroup::Engine);
    // A reachable download page is not a working update source: only a manifest Plinth could actually read is.
    let update_ok = probes.iter().any(|p| p.group == SourceGroup::Update && p.state.usable() && !p.fallback);
    let github_api_ok = probes
        .iter()
        .any(|p| p.group == SourceGroup::Engine && p.name == "api.github.com" && p.state.usable());
    let offline = !models_ok && !engines_ok && !update_ok;

    let mut next = Vec::new();
    if !models_ok || offline {
        next.push(NextAction::ImportModel);
        next.push(NextAction::CopyLink);
    }
    if !engines_ok || offline {
        next.push(NextAction::EngineImport);
    }
    if !update_ok || offline {
        next.push(NextAction::ManualUpdate);
    }
    if offline && !next.contains(&NextAction::CopyLink) {
        next.push(NextAction::CopyLink);
    }

    let changed = source_order != settings.source_order
        || endpoints != settings.endpoints
        || modelscope_endpoints != settings.modelscope_endpoints
        || github_mirrors != settings.github_mirrors;

    Recommendation {
        source_order,
        endpoints,
        modelscope_endpoints,
        github_mirrors,
        changed,
        models_ok,
        engines_ok,
        update_ok,
        github_api_ok,
        offline,
        next,
    }
}

/// Write a suggestion into the settings, the way the "use the suggested order" button does. Marks the order
/// as [`NetworkSource::Detected`], so the screen can say where it came from and nothing claims it was typed.
/// The settings are validated afterwards, exactly as any other change is.
pub fn apply(settings: &mut Settings, rec: &Recommendation) -> crate::Result<()> {
    settings.endpoints = rec.endpoints.clone();
    if !rec.modelscope_endpoints.is_empty() {
        settings.modelscope_endpoints = rec.modelscope_endpoints.clone();
    }
    settings.github_mirrors = rec.github_mirrors.clone();
    settings.source_order = rec.source_order;
    settings.network_source = NetworkSource::Detected;
    settings.validate()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;

    /// A fixture is what the desktop backend sends: one JSON object of probes. Parsing it here is the same
    /// thing the settings screen does, so a change of shape breaks this test before it breaks the UI.
    fn report(json: &str) -> Vec<SourceProbe> {
        serde_json::from_str::<Vec<SourceProbe>>(json).expect("fixture parses")
    }

    /// The China profile of `docs/network-audit-china-no-vpn.md`: Hugging Face direct blocked, hf-mirror up,
    /// ModelScope up, `github.com` blocked, the mirror up, `api.github.com` blocked, the Pages site up.
    const CHINA: &str = r#"[
      {"group":"model","kind":"huggingface","name":"hf-mirror.com","url":"https://hf-mirror.com/api/models?limit=1","state":"ok","http_status":200,"elapsed_ms":210},
      {"group":"model","kind":"huggingface","name":"huggingface.co","url":"https://huggingface.co/api/models?limit=1","state":"blocked","elapsed_ms":4000},
      {"group":"model","kind":"modelscope","name":"modelscope.cn","url":"https://modelscope.cn/","state":"ok","http_status":200,"elapsed_ms":180},
      {"group":"engine","name":"api.github.com","url":"https://api.github.com/repos/Scorp1o117/plinth/releases/latest","state":"blocked","elapsed_ms":4000},
      {"group":"engine","name":"github.com","url":"https://github.com/Scorp1o117/plinth/releases/latest","state":"blocked","elapsed_ms":4000},
      {"group":"engine","name":"gh-proxy.com","url":"https://gh-proxy.com/https://github.com/Scorp1o117/plinth/releases/latest","state":"ok","http_status":200,"elapsed_ms":900},
      {"group":"update","name":"latest.json","url":"https://github.com/Scorp1o117/plinth/releases/latest/download/latest.json","state":"blocked","elapsed_ms":4000},
      {"group":"update","name":"plinth.sc117.org","url":"https://plinth.sc117.org/updates/latest.json","state":"ok","http_status":200,"elapsed_ms":300}
    ]"#;

    /// A PC with direct access everywhere: nothing about the defaults is a problem.
    const INTERNATIONAL: &str = r#"[
      {"group":"model","kind":"huggingface","name":"hf-mirror.com","url":"https://hf-mirror.com/api/models?limit=1","state":"ok","http_status":200,"elapsed_ms":180},
      {"group":"model","kind":"huggingface","name":"huggingface.co","url":"https://huggingface.co/api/models?limit=1","state":"ok","http_status":200,"elapsed_ms":120},
      {"group":"engine","name":"api.github.com","url":"https://api.github.com/repos/Scorp1o117/plinth/releases/latest","state":"ok","http_status":200,"elapsed_ms":150},
      {"group":"engine","name":"github.com","url":"https://github.com/Scorp1o117/plinth/releases/latest","state":"ok","http_status":200,"elapsed_ms":160},
      {"group":"engine","name":"gh-proxy.com","url":"https://gh-proxy.com/https://github.com/Scorp1o117/plinth/releases/latest","state":"ok","http_status":200,"elapsed_ms":700},
      {"group":"update","name":"latest.json","url":"https://github.com/Scorp1o117/plinth/releases/latest/download/latest.json","state":"ok","http_status":200,"elapsed_ms":150}
    ]"#;

    /// Nothing answers: the offline profile (an air-gapped PC, or a line that is simply down).
    const OFFLINE: &str = r#"[
      {"group":"model","kind":"huggingface","name":"hf-mirror.com","url":"https://hf-mirror.com/api/models?limit=1","state":"blocked","elapsed_ms":4000},
      {"group":"model","kind":"huggingface","name":"huggingface.co","url":"https://huggingface.co/api/models?limit=1","state":"blocked","elapsed_ms":4000},
      {"group":"engine","name":"api.github.com","url":"https://api.github.com/repos/Scorp1o117/plinth/releases/latest","state":"blocked","elapsed_ms":4000},
      {"group":"update","name":"latest.json","url":"https://github.com/Scorp1o117/plinth/releases/latest/download/latest.json","state":"blocked","elapsed_ms":4000}
    ]"#;

    #[test]
    fn a_china_profile_suggests_modelscope_and_keeps_the_working_mirror() {
        let probes = report(CHINA);
        let mut s = Settings::default();
        s.modelscope_endpoints = vec!["https://modelscope.cn".into()];
        let rec = recommend(&s, &probes);
        assert!(rec.models_ok, "hf-mirror and ModelScope both answered");
        assert!(rec.engines_ok, "the mirror answered");
        assert!(rec.update_ok, "the signed copy on Pages answered; the app updates through it");
        assert!(!rec.github_api_ok, "the checksum API is blocked");
        assert!(!rec.changed, "Hugging Face still works through hf-mirror: the default order stands");
        assert_eq!(rec.github_mirrors, vec!["https://gh-proxy.com".to_string()]);
        assert!(rec.next.is_empty(), "every journey has an automatic path, so no manual one is offered");

        // With Hugging Face truly gone, ModelScope alone remains: a Hugging-Face-only order cannot download.
        let probes: Vec<SourceProbe> = report(CHINA)
            .into_iter()
            .map(|p| if p.kind == Some(SourceKind::HuggingFace) { SourceProbe { state: ProbeState::Blocked, ..p } } else { p })
            .collect();
        let rec = recommend(&s, &probes);
        assert_eq!(rec.source_order, SourceOrder::ModelScopeFirst);
        assert!(rec.changed);
        assert!(!rec.next.contains(&NextAction::ImportModel), "a model source still works");
    }

    #[test]
    fn an_international_profile_is_told_that_nothing_needs_changing() {
        let probes = report(INTERNATIONAL);
        let s = Settings::default();
        let rec = recommend(&s, &probes);
        assert!(!rec.changed, "{rec:?}");
        assert_eq!(rec.source_order, SourceOrder::HuggingFaceOnly);
        assert_eq!(rec.endpoints, s.endpoints);
        assert_eq!(rec.github_mirrors, s.github_mirrors);
        assert!(rec.next.is_empty());
        assert!(rec.github_api_ok);
    }

    #[test]
    fn nothing_reachable_is_offline_and_names_every_manual_path() {
        let probes = report(OFFLINE);
        let s = Settings::default();
        let rec = recommend(&s, &probes);
        assert!(rec.offline);
        assert_eq!(rec.next, vec![NextAction::ImportModel, NextAction::CopyLink, NextAction::EngineImport, NextAction::ManualUpdate]);
        assert_eq!(rec.source_order, s.source_order, "nothing was learned, so nothing is narrowed");
    }

    #[test]
    fn a_mirror_is_reordered_never_added_and_never_removed() {
        let probes = report(CHINA);
        let mut s = Settings::default();
        s.github_mirrors = vec!["https://dead.example".into(), "https://gh-proxy.com".into()];
        let probes = {
            let mut v = probes;
            v.push(SourceProbe::new(SourceGroup::Engine, "dead.example", "https://dead.example/https://github.com/x", ProbeState::Blocked));
            v
        };
        let rec = recommend(&s, &probes);
        assert_eq!(rec.github_mirrors, vec!["https://gh-proxy.com".to_string(), "https://dead.example".to_string()]);
        assert_eq!(rec.github_mirrors.len(), s.github_mirrors.len(), "nothing is dropped");

        // An empty list stays empty: no mirror is ever introduced by a suggestion.
        let mut s = Settings::default();
        s.github_mirrors.clear();
        assert!(recommend(&s, &probes).github_mirrors.is_empty());
    }

    #[test]
    fn applying_a_suggestion_is_explicit_and_is_what_marks_it_detected() {
        let probes: Vec<SourceProbe> = report(CHINA)
            .into_iter()
            .map(|p| if p.kind == Some(SourceKind::HuggingFace) { SourceProbe { state: ProbeState::Blocked, ..p } } else { p })
            .collect();
        let mut s = Settings::default();
        let before = s.clone();
        let rec = recommend(&s, &probes);
        // Reading a suggestion changes nothing: no silent switch.
        assert_eq!(s, before);
        assert_eq!(s.network_source, NetworkSource::Default);

        apply(&mut s, &rec).unwrap();
        assert_eq!(s.source_order, SourceOrder::ModelScopeFirst);
        assert_eq!(s.network_source, NetworkSource::Detected);
        assert_eq!(s.endpoints, rec.endpoints);
        assert_eq!(s.modelscope_endpoints, rec.modelscope_endpoints);
        assert_ne!(s, before);
    }

    #[test]
    fn a_manual_order_that_works_is_left_alone_and_keeps_its_provenance() {
        let probes = report(INTERNATIONAL);
        let mut s = Settings::default();
        s.source_order = SourceOrder::ModelScopeFirst;
        s.modelscope_endpoints = vec!["https://modelscope.cn".into()];
        s.network_source = NetworkSource::Manual;
        let probes = {
            let mut v = probes;
            v.push(SourceProbe::new(SourceGroup::Model, "modelscope.cn", "https://modelscope.cn/", ProbeState::Ok).with_kind(SourceKind::ModelScope));
            v
        };
        let rec = recommend(&s, &probes);
        assert_eq!(rec.source_order, SourceOrder::ModelScopeFirst, "the person's order stands when both work");
        assert!(!rec.changed, "nothing to suggest");
        apply(&mut s, &rec).unwrap();
        assert_eq!(s.network_source, NetworkSource::Detected, "applying is an explicit act and says so");
    }

    #[test]
    fn a_base_is_matched_at_its_own_path_and_not_as_a_prefix() {
        // `huggingface.co.evil` is not `huggingface.co`: a host that merely starts with the same characters cannot make
        // the real endpoint look reachable.
        let probes = report(r#"[{"group":"model","kind":"huggingface","name":"x","url":"https://huggingface.co.evil/api/models?limit=1","state":"ok"}]"#);
        let s = Settings::default();
        let rec = recommend(&s, &probes);
        assert!(!rec.models_ok);
        assert!(rec.offline, "nothing else answered either");
    }

    #[test]
    fn a_reachable_fallback_page_is_not_a_working_update_source() {
        // The download page carries the installer, not the update channel: only a manifest that answered counts.
        let probes = report(
            r#"[{"group":"update","name":"plinth.sc117.org","url":"https://plinth.sc117.org/","state":"ok","http_status":200,"fallback":true}]"#,
        );
        let s = Settings::default();
        let rec = recommend(&s, &probes);
        assert!(!rec.update_ok);
        // No journey has a usable source, so the manual paths are the answer — whether or not a page answered.
        assert!(rec.offline);
        assert_eq!(rec.next, vec![NextAction::ImportModel, NextAction::CopyLink, NextAction::EngineImport, NextAction::ManualUpdate]);
    }

    #[test]
    fn a_fixture_with_fewer_fields_still_parses_and_a_failed_source_is_not_usable() {
        let probes = report(r#"[{"group":"engine","name":"github.com","url":"https://github.com/x","state":"wrong_address"}]"#);
        assert_eq!(probes[0].method, "GET");
        assert_eq!(probes[0].elapsed_ms, 0);
        assert!(!probes[0].state.usable());
        assert!(probes[0].state.reachable(), "the host answered, just not usefully");
        assert!(!ProbeState::Blocked.reachable());
        assert!(!ProbeState::Skipped.reachable());
        let s = Settings::default();
        let rec = recommend(&s, &probes);
        assert!(rec.offline, "a wrong address is not a working source");
    }

    #[test]
    fn the_interface_language_decides_nothing_about_the_sources() {
        // "No region from the UI language": the same PC in English and in Chinese gets the same rows and the same
        // suggestion. The probes are the only input that may decide anything.
        let probes = report(CHINA);
        let mut zh = Settings::default();
        zh.language = "zh-CN".into();
        let mut en = Settings::default();
        en.language = "en".into();
        assert_eq!(recommend(&zh, &probes), recommend(&en, &probes));
    }

    #[test]
    fn the_probe_addresses_are_the_shapes_the_download_paths_use() {
        assert_eq!(hf_probe_url("https://hf-mirror.com/"), "https://hf-mirror.com/api/models?limit=1");
        assert_eq!(model_probe_url(SourceKind::ModelScope, "https://modelscope.cn/"), "https://modelscope.cn/");
        assert_eq!(github_api_probe_url("Scorp1o117/plinth"), "https://api.github.com/repos/Scorp1o117/plinth/releases/latest");
        assert_eq!(github_release_probe_url("Scorp1o117/plinth/"), "https://github.com/Scorp1o117/plinth/releases/latest");
        assert_eq!(
            mirror_probe_url("https://gh-proxy.com/", "https://github.com/Scorp1o117/plinth/releases/latest"),
            "https://gh-proxy.com/https://github.com/Scorp1o117/plinth/releases/latest"
        );
    }

    #[test]
    fn the_patch_is_the_same_object_apply_writes() {
        let probes = report(OFFLINE);
        let mut s = Settings::default();
        let rec = recommend(&s, &probes);
        let patch = rec.patch();
        assert_eq!(patch["source_order"], "huggingface_only");
        assert_eq!(patch["network_source"], "detected");
        // Applying through the same values the patch carries gives the same settings `apply` gives.
        s.source_order = SourceOrder::parse(patch["source_order"].as_str().unwrap());
        assert_eq!(s.source_order, rec.source_order);
    }

    #[test]
    fn the_network_source_words_round_trip_and_a_stranger_word_is_the_default() {
        for w in [NetworkSource::Default, NetworkSource::Detected, NetworkSource::Manual] {
            assert_eq!(NetworkSource::parse(w.as_str()), w);
        }
        assert_eq!(NetworkSource::parse(""), NetworkSource::Default);
        assert_eq!(NetworkSource::parse("whatever"), NetworkSource::Default);
        for g in [SourceGroup::Model, SourceGroup::Engine, SourceGroup::Update] {
            let word = g.as_str();
            let back: SourceGroup = serde_json::from_str(&format!("\"{word}\"")).unwrap();
            assert_eq!(back, g);
        }
    }
}
