//! User settings in `%APPDATA%\Plinth\settings.json` (ADR 0002, "Data root").
//!
//! Tests and tools pass an explicit path to [`SettingsStore::at`]; only [`SettingsStore::default_location`]
//! looks at `%APPDATA%`.

use std::fmt;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::download::source::{SourceKind, SourceOrder, DEFAULT_MODELSCOPE_ENDPOINTS};
use crate::error::{Error, IoContext, Result};
use crate::secrets::{CredentialStore, SecretStore, HF_TOKEN, MODELSCOPE_TOKEN, REMOTE_ACCESS_KEY, REMOTE_MANAGEMENT_KEY, REMOTE_REVOKE};

pub const SETTINGS_SCHEMA: u32 = 1;
/// What the record of a confirmed "remote access is on" says (see [`SettingsStore::remote_confirmed`]).
const CONFIRMED: &[u8] = b"remote access was switched on and saved\n";
pub const DEFAULT_GATEWAY_PORT: u16 = 17870;
pub const DEFAULT_ENDPOINTS: [&str; 2] = ["https://hf-mirror.com", "https://huggingface.co"];
/// GitHub mirrors tried before the official address, in order (`<mirror>/<official url>`).
pub const DEFAULT_GITHUB_MIRRORS: [&str; 1] = ["https://gh-proxy.com"];

/// The engine folders the person added, from `engine_scan` in `<data dir>/desktop-ui.json`: the same setting the
/// desktop app reads. They are searched read-only for builds (issue #39, part 5).
pub fn engine_scan_dirs(data_dir: &Path) -> Result<Vec<PathBuf>> {
    let v = read_engine_scan_settings(data_dir)?;
    Ok(v.get("engine_scan")
        .and_then(serde_json::Value::as_array)
        .map(|a| a.iter().filter_map(|x| x.as_str()).map(PathBuf::from).collect())
        .unwrap_or_default())
}

/// Add one engine folder to `engine_scan`, unless it is there already (compared case-insensitively, as Windows paths
/// are). Returns every folder after the change and whether this one was added.
pub fn add_engine_scan_dir(data_dir: &Path, dir: &Path) -> Result<(Vec<PathBuf>, bool)> {
    let mut dirs = engine_scan_dirs(data_dir)?;
    let key = dir_key(dir);
    if dirs.iter().any(|d| dir_key(d) == key) {
        return Ok((dirs, false));
    }
    dirs.push(dir.to_path_buf());
    write_engine_scan_dirs(data_dir, &dirs)?;
    Ok((dirs, true))
}

/// Remove one engine folder from `engine_scan`. Returns every folder after the change and whether one was removed.
pub fn remove_engine_scan_dir(data_dir: &Path, dir: &Path) -> Result<(Vec<PathBuf>, bool)> {
    let dirs = engine_scan_dirs(data_dir)?;
    let key = dir_key(dir);
    let kept: Vec<PathBuf> = dirs.iter().filter(|d| dir_key(d) != key).cloned().collect();
    let removed = kept.len() != dirs.len();
    if removed {
        write_engine_scan_dirs(data_dir, &kept)?;
    }
    Ok((kept, removed))
}

fn dir_key(p: &Path) -> String {
    // Both spellings of one folder must compare equal: a short 8.3 path and the long one, a junction and its target.
    // On Unix there are no 8.3 names or drive separators and folder names are case-sensitive, so the comparison is exact.
    let full = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let s = full.to_string_lossy();
    #[cfg(windows)]
    {
        let s = s.strip_prefix(r"\\?\").unwrap_or(&s);
        s.replace('/', r"\").trim_end_matches(r"\").to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        s.trim_end_matches('/').to_string()
    }
}

fn read_engine_scan_settings(data_dir: &Path) -> Result<serde_json::Value> {
    let path = data_dir.join("desktop-ui.json");
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(serde_json::json!({})),
        Err(source) => return Err(Error::Io { path, source }),
    };
    let v: serde_json::Value = serde_json::from_str(&text).map_err(|source| Error::Json { path, source })?;
    if !v.is_object() {
        return Err(Error::Settings("desktop-ui.json should contain an object".into()));
    }
    Ok(v)
}

/// Write the folder list into `desktop-ui.json`, keeping every other setting: a temp file and a rename, so a Plinth
/// that starts meanwhile reads either the old or the new file.
fn write_engine_scan_dirs(data_dir: &Path, dirs: &[PathBuf]) -> Result<()> {
    let path = data_dir.join("desktop-ui.json");
    std::fs::create_dir_all(data_dir).at(data_dir)?;
    let mut v = read_engine_scan_settings(data_dir)?;
    v["engine_scan"] = serde_json::Value::Array(dirs.iter().map(|d| serde_json::Value::String(d.to_string_lossy().into_owned())).collect());
    let tmp = path.with_extension("json.tmp");
    let data = serde_json::to_vec_pretty(&v).map_err(|source| Error::Json { path: path.clone(), source })?;
    std::fs::write(&tmp, data).at(&tmp)?;
    std::fs::rename(&tmp, &path).at(&path)?;
    Ok(())
}

/// The Plinth data folder, the one place the desktop app and the command line both keep `settings.json`:
/// `PLINTH_DATA_DIR` when set, else `%APPDATA%\Plinth` (without `APPDATA`, not Windows: `$XDG_CONFIG_HOME` or `~/.config`).
pub fn data_dir() -> Result<PathBuf> {
    if let Some(d) = std::env::var_os("PLINTH_DATA_DIR").filter(|d| !d.is_empty()) {
        return Ok(PathBuf::from(d));
    }
    let base = std::env::var_os("APPDATA")
        .or_else(|| std::env::var_os("XDG_CONFIG_HOME"))
        .map(PathBuf::from)
        .filter(|b| !b.as_os_str().is_empty())
        .or_else(|| std::env::var_os("HOME").filter(|h| !h.is_empty()).map(|h| Path::new(&h).join(".config")))
        .ok_or_else(|| Error::Settings("cannot find the Plinth data folder (no APPDATA, XDG_CONFIG_HOME or HOME; set PLINTH_DATA_DIR)".into()))?;
    Ok(base.join("Plinth"))
}

/// Clear the two saved model choices for the removed revision. Older choices without
/// a revision only name the repository and are cleared when that repository matches.
pub fn clear_model_selection(ui: &mut serde_json::Value, id: &str) -> Vec<String> {
    let (repo, revision) = id.rsplit_once('@').unwrap_or((id, ""));
    let matches = |v: &serde_json::Value| {
        v.get("repo").and_then(serde_json::Value::as_str) == Some(repo)
            && v.get("revision").and_then(serde_json::Value::as_str).filter(|r| !r.is_empty())
                .is_none_or(|saved| saved == revision)
    };
    let mut cleared = Vec::new();
    if let Some(ui) = ui.as_object_mut() {
        if ui.get("current_model").is_some_and(matches) {
            ui.remove("current_model");
            cleared.push("current_model".to_string());
        }
        if let Some(choices) = ui.get_mut("onboarding").and_then(|o| o.get_mut("choices")).and_then(|c| c.as_object_mut()) {
            if choices.get("model").is_some_and(matches) {
                choices.remove("model");
                cleared.push("onboarding.choices.model".to_string());
            }
        }
    }
    cleared
}

/// Clear a removed model from <data dir>/desktop-ui.json and report the choices that were cleared.
pub fn clear_model_references(data_dir: &Path, id: &str) -> Result<Vec<String>> {
    let path = data_dir.join("desktop-ui.json");
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => return Err(Error::Io { path, source }),
    };
    let mut v = serde_json::from_str(&text).map_err(|source| Error::Json { path: path.clone(), source })?;
    let cleared = clear_model_selection(&mut v, id);
    if cleared.is_empty() {
        return Ok(cleared);
    }
    let data = serde_json::to_vec_pretty(&v).map_err(|source| Error::Json { path: path.clone(), source })?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, data).at(&tmp)?;
    std::fs::rename(&tmp, &path).at(&path)?;
    Ok(cleared)
}

/// The gateway port the app and `plinth status` agree on: `gateway_port` of the shared `settings.json`, else the default.
/// Only that one number is read from the file (no secrets are touched), and any problem gives the default.
pub fn configured_gateway_port() -> u16 {
    data_dir().ok().map(|d| gateway_port_in(&d.join("settings.json"))).unwrap_or(DEFAULT_GATEWAY_PORT)
}

fn gateway_port_in(settings_file: &Path) -> u16 {
    saved_json(settings_file).map(|v| gateway_port_of(&v)).unwrap_or(DEFAULT_GATEWAY_PORT)
}

/// `settings.json` as plain JSON. Only the few plain fields below are looked at; no secret is read from it.
fn saved_json(settings_file: &Path) -> Option<serde_json::Value> {
    std::fs::read(settings_file).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
}

fn gateway_port_of(v: &serde_json::Value) -> u16 {
    v.get("gateway_port").and_then(|p| p.as_u64()).and_then(|p| u16::try_from(p).ok()).filter(|p| *p >= 1024).unwrap_or(DEFAULT_GATEWAY_PORT)
}

/// How long an engine may take to become ready when nothing else says: 30 minutes. The old default was 600 s, sized for the
/// fastest disk a 38 GB pack was ever loaded from; a spinning or external disk gets close to ten minutes of pure reading before
/// the engine has even started.
pub const DEFAULT_READY_TIMEOUT_SECS: u64 = 1800;

/// The engine numbers of `settings.json` as the engine crate reads them: plain, secret-free fields only, so a start or a
/// conversion never has to open the credential store. `None` is "Plinth's default" (0 in the file, or no value).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EngineLimits {
    /// Working-set ceiling of a conversion program (MiB).
    pub conversion_working_set_mib: Option<u64>,
    /// Private-memory ceiling of a conversion program (MiB).
    pub conversion_private_mib: Option<u64>,
    /// How long an engine may take to become ready (seconds).
    pub ready_timeout_secs: Option<u64>,
}

impl EngineLimits {
    /// Read from the shared `settings.json`. A file that cannot be read, a bad value or a missing one is "Plinth's default".
    pub fn read() -> EngineLimits {
        data_dir().ok().and_then(|d| saved_json(&d.join("settings.json"))).map(|v| Self::of(&v)).unwrap_or_default()
    }

    /// [`EngineLimits::read`] for a settings file already parsed.
    pub fn of(v: &serde_json::Value) -> EngineLimits {
        let n = |k: &str| v.get(k).and_then(|x| x.as_u64()).filter(|x| *x > 0);
        EngineLimits {
            conversion_working_set_mib: n("conversion_working_set_mib"),
            conversion_private_mib: n("conversion_private_mib"),
            ready_timeout_secs: n("engine_ready_timeout_secs"),
        }
    }

    /// The ready timeout in force: the setting, else [`DEFAULT_READY_TIMEOUT_SECS`].
    pub fn ready_timeout(&self) -> std::time::Duration {
        std::time::Duration::from_secs(self.ready_timeout_secs.unwrap_or(DEFAULT_READY_TIMEOUT_SECS))
    }
}

/// A MiB setting: 0 is "Plinth's default"; anything else must be at least `least`.
fn check_mib(name: &str, v: &mut u32, least: u32) -> Result<()> {
    if *v != 0 && *v < least {
        return Err(Error::Settings(format!("{name} must be 0 (Plinth's default) or at least {least} MiB; it is {v}")));
    }
    Ok(())
}

/// The address `plinth run`, `serve` and `gateway` bind when no `--listen` is given: the app's saved gateway port on this PC's
/// loopback address. The app's saved bind address is honoured only when it is a loopback one; a saved LAN address (remote
/// access) is never taken over silently, because opening the gateway to other devices needs an access key and an explicit
/// `--listen`.
pub fn default_gateway_listen() -> std::net::SocketAddr {
    let v = data_dir().ok().and_then(|d| saved_json(&d.join("settings.json")));
    listen_of(v.as_ref())
}

fn listen_of(v: Option<&serde_json::Value>) -> std::net::SocketAddr {
    let port = v.map(gateway_port_of).unwrap_or(DEFAULT_GATEWAY_PORT);
    let ip = v
        .and_then(|v| v.get("remote"))
        .and_then(|r| r.get("listen"))
        .and_then(|l| l.as_str())
        .and_then(|l| l.trim().parse::<std::net::IpAddr>().ok())
        .filter(|ip| ip.is_loopback())
        .unwrap_or(std::net::IpAddr::from([127, 0, 0, 1]));
    std::net::SocketAddr::new(ip, port)
}

/// The library folder the desktop app uses for new files: `active_library` in the shared `settings.json`. `None` when the app
/// has not picked one (it then proposes the fixed disk with the most free space on Windows, and the person's own `~/Plinth`
/// on Unix, which the command line never creates by itself).
pub fn configured_library() -> Option<PathBuf> {
    let v = saved_json(&data_dir().ok()?.join("settings.json"))?;
    library_of(&v)
}

fn library_of(v: &serde_json::Value) -> Option<PathBuf> {
    v.get("active_library").and_then(|p| p.as_str()).map(str::trim).filter(|p| !p.is_empty()).map(PathBuf::from)
}

/// The `api` switch of `settings.json` (the desktop app's Settings page): an API request that says nothing about reasoning
/// gets no thinking. Off unless the file says otherwise, so a request only gets what it asks for by default.
pub fn configured_api_thinking_off() -> bool {
    data_dir().map(|d| configured_api_thinking_off_in(&d.join("settings.json"))).unwrap_or(false)
}

fn configured_api_thinking_off_in(settings_file: &Path) -> bool {
    saved_json(settings_file).and_then(|v| v.get("api")?.get("thinking_off_by_default")?.as_bool()).unwrap_or(false)
}

/// `http://127.0.0.1:<configured gateway port>`: where the desktop app's gateway (or `plinth run`) listens by default.
pub fn default_gateway_url() -> String {
    format!("http://127.0.0.1:{}", configured_gateway_port())
}

pub const SERVICE_PROTOCOL_ERROR: &str = "Unsupported service protocol";
pub const SERVICE_URL_ERROR: &str = "Invalid service base URL";

/// One explicitly registered external inference service: only its protocol and canonical API base live in
/// `settings.json`. Registration is metadata only: it never contacts, probes, forwards to or collects a key for it,
/// and it is never a local Plinth instance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExternalService {
    pub protocol: String,
    pub base_url: String,
}

/// The public service description shared with the desktop's `describeService`: protocol, canonical API base and the
/// derived model-list address. The list address is derived only; nothing requests it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceDescription {
    pub protocol: String,
    pub base_url: String,
    pub models_url: String,
}

impl ExternalService {
    pub fn description(&self) -> std::result::Result<ServiceDescription, &'static str> {
        describe_service(&self.protocol, &self.base_url)
    }
}

fn is_js_space_or_control(c: char) -> bool {
    matches!(c, '\u{0000}'..='\u{001f}' | '\u{007f}'..='\u{009f}') || c.is_whitespace() || c == '\u{feff}'
}

/// Describe one explicit HTTP(S) API base exactly like the desktop's `ui/js/service-discovery.mjs` `describeService`.
/// Only metadata is computed: no network, probing, model-list request, routing or key handling happens here.
pub fn describe_service(protocol: &str, base_url: &str) -> std::result::Result<ServiceDescription, &'static str> {
    let list_suffix = match protocol {
        "openai" => "/models",
        "ollama" => "/tags",
        _ => return Err(SERVICE_PROTOCOL_ERROR),
    };
    let rest = if base_url.get(..8).is_some_and(|p| p.eq_ignore_ascii_case("https://")) {
        &base_url[8..]
    } else if base_url.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("http://")) {
        &base_url[7..]
    } else {
        return Err(SERVICE_URL_ERROR);
    };
    if rest.is_empty() || rest.starts_with('/') {
        return Err(SERVICE_URL_ERROR);
    }
    if base_url.chars().any(|c| matches!(c, '\\' | '?' | '#') || is_js_space_or_control(c)) {
        return Err(SERVICE_URL_ERROR);
    }
    if rest.split('/').next().unwrap_or("").contains('@') {
        return Err(SERVICE_URL_ERROR);
    }
    for segment in rest.split('/').skip(1) {
        let lower = segment.to_ascii_lowercase();
        if matches!(lower.as_str(), "." | ".." | "%2e" | ".%2e" | "%2e." | "%2e%2e") {
            return Err(SERVICE_URL_ERROR);
        }
    }
    let mut url = reqwest::Url::parse(base_url).map_err(|_| SERVICE_URL_ERROR)?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(SERVICE_URL_ERROR);
    }
    if url.path().chars().all(|c| c == '/') {
        url.set_path(if protocol == "openai" { "/v1" } else { "/api" });
    }
    let serialized = url.as_str();
    // One stable normalization: strip every trailing slash at once, preserving middle path segments.
    let base = serialized.trim_end_matches('/');
    Ok(ServiceDescription {
        protocol: protocol.to_string(),
        base_url: base.to_string(),
        models_url: format!("{base}{list_suffix}"),
    })
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub schema: u32,
    /// Library roots the user picked. Each has its own store (hardlinks do not cross volumes).
    pub library_roots: Vec<PathBuf>,
    /// The library new downloads go to; one of `library_roots`.
    pub active_library: Option<PathBuf>,
    /// Hugging Face endpoints in the order they are tried.
    pub endpoints: Vec<String>,
    /// GitHub mirrors for engine downloads and update checks, in the order they are tried. The
    /// official address is always tried last. An empty list means no mirror.
    pub github_mirrors: Vec<String>,
    /// Optional proxy URL, e.g. `http://127.0.0.1:7890`. Overrides the system proxy.
    pub proxy: Option<String>,
    /// Optional Hugging Face token. Never logged: `Debug` hides it. With a [`SecretStore`] on the [`SettingsStore`] it is kept
    /// there and never written to `settings.json`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hf_token: Option<String>,
    /// ModelScope bases in the order they are tried (issue #80). Empty in every settings file written
    /// before ModelScope existed — and, with the default `source_order`, never consulted: the base is
    /// then filled in only when an order that names ModelScope is in force and no base was configured
    /// (see `Settings::validate`).
    pub modelscope_endpoints: Vec<String>,
    /// Which sources a model download may come from, and in which order (issue #80). The default keeps
    /// every download on Hugging Face exactly as before; `ModelScopeFirst`/`ModelScopeOnly` are the
    /// person's explicit choice, shown in the UI as the order they will be tried.
    pub source_order: SourceOrder,
    /// Explicit consent to compare public model mirrors within the preferred registry.
    pub smart_source: bool,
    /// Where the source order and the lists around it came from (0.1.8 network check): the build's defaults, a
    /// suggestion the person applied, or a hand edit. Only recorded — a later suggestion never re-applies
    /// itself over either the person's own edit or a previous suggestion.
    pub network_source: crate::netdiag::NetworkSource,
    /// Optional ModelScope token (issue #80). Public files need none; when one is saved it goes only to
    /// ModelScope origins — never to Hugging Face, a mirror or a CDN redirect target. Kept like
    /// `hf_token`: hidden by `Debug`, in the secret store when there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modelscope_token: Option<String>,
    pub gateway_port: u16,
    /// Opt-in access from other devices (release plan item 9). Off by default.
    pub remote: RemoteSettings,
    /// The LAN mode of 0.1.7 (owner decision): on/off, and whether a key is still required. It is kept in step with
    /// [`RemoteSettings`] by [`Settings::validate`] so there is one truth for the listener, the keys and the switch.
    pub lan: LanSettings,
    /// UI language tag.
    pub language: String,
    /// Always off in the first release; there is no telemetry code.
    pub telemetry: bool,
    /// The app's built-in chat: reply length and thinking.
    pub chat: ChatSettings,
    /// The unified API for outside clients (OpenAI- and Anthropic-compatible requests).
    pub api: ApiSettings,
    /// The gateway-side auto-load values (section 6.2): who may start an instance from a request,
    /// and how long one request waits for it. Unset means the library's `autoload.json`, then the
    /// 0.1.7 default.
    pub gateway: GatewaySettings,
    /// How much of the line the downloader uses: files and range requests at a time.
    pub downloads: DownloadSettings,
    /// Working-set ceiling of every conversion program, in MiB. 0 (the default) is Plinth's own: half the installed RAM, at
    /// least 2 GiB (see `MemoryLimits::for_conversion`). A person raises it on a PC that has the RAM for a converter that keeps
    /// more of the model it maps.
    pub conversion_working_set_mib: u32,
    /// Private-memory (commit) ceiling of every conversion program, in MiB. 0 (the default) is Plinth's own 8 GiB.
    pub conversion_private_mib: u32,
    /// How long an engine may take to become ready before the start fails, in seconds. 0 (the default) is Plinth's own
    /// [`DEFAULT_READY_TIMEOUT_SECS`]; a 38 GB pack on a slow or external disk is what needs more.
    pub engine_ready_timeout_secs: u32,
    /// MTP notices the user put away with "Not now": the SHA-256 of the shard whose notice stays hidden until the user asks again
    /// (the model card's "Check for an MTP update" removes it). Compared without case.
    pub mtp_not_now: Vec<String>,
    /// External inference services the person explicitly registered by protocol and API base. Addresses only: these
    /// are not local instances, and registering, listing or removing them never contacts, probes, forwards to or
    /// collects a key for them. Empty by default; files from older builds load without this field.
    pub external_services: Vec<ExternalService>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            schema: SETTINGS_SCHEMA,
            library_roots: vec![],
            active_library: None,
            endpoints: DEFAULT_ENDPOINTS.iter().map(|s| s.to_string()).collect(),
            github_mirrors: DEFAULT_GITHUB_MIRRORS.iter().map(|s| s.to_string()).collect(),
            proxy: None,
            hf_token: None,
            modelscope_endpoints: vec![],
            source_order: SourceOrder::default(),
            smart_source: false,
            network_source: crate::netdiag::NetworkSource::Default,
            modelscope_token: None,
            gateway_port: DEFAULT_GATEWAY_PORT,
            remote: RemoteSettings::default(),
            lan: LanSettings::default(),
            language: "zh-CN".into(),
            telemetry: false,
            chat: ChatSettings::default(),
            api: ApiSettings::default(),
            gateway: GatewaySettings::default(),
            downloads: DownloadSettings::default(),
            conversion_working_set_mib: 0,
            conversion_private_mib: 0,
            engine_ready_timeout_secs: 0,
            mtp_not_now: vec![],
            external_services: vec![],
        }
    }
}

impl fmt::Debug for Settings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Settings")
            .field("schema", &self.schema)
            .field("library_roots", &self.library_roots)
            .field("active_library", &self.active_library)
            .field("endpoints", &self.endpoints)
            .field("github_mirrors", &self.github_mirrors)
            .field("proxy", &self.proxy)
            .field("hf_token", &self.hf_token.as_ref().map(|_| "<hidden>"))
            .field("modelscope_endpoints", &self.modelscope_endpoints)
            .field("source_order", &self.source_order)
            .field("network_source", &self.network_source)
            .field("modelscope_token", &self.modelscope_token.as_ref().map(|_| "<hidden>"))
            .field("gateway_port", &self.gateway_port)
            .field("remote", &self.remote)
            .field("lan", &self.lan)
            .field("language", &self.language)
            .field("telemetry", &self.telemetry)
            .field("chat", &self.chat)
            .field("gateway", &self.gateway)
            .field("downloads", &self.downloads)
            .field("conversion_working_set_mib", &self.conversion_working_set_mib)
            .field("conversion_private_mib", &self.conversion_private_mib)
            .field("engine_ready_timeout_secs", &self.engine_ready_timeout_secs)
            .field("mtp_not_now", &self.mtp_not_now)
            .field("external_services", &self.external_services)
            .finish()
    }
}

impl Settings {
    /// Register one external inference service by explicit protocol and API base. Returns the canonical
    /// description and whether it was newly added; an identical protocol and address is idempotent. Metadata only.
    pub fn add_external_service(&mut self, protocol: &str, base_url: &str) -> std::result::Result<(ServiceDescription, bool), &'static str> {
        let desc = describe_service(protocol, base_url)?;
        if self.external_services.iter().any(|s| s.protocol == desc.protocol && s.base_url == desc.base_url) {
            return Ok((desc, false));
        }
        self.external_services.push(ExternalService { protocol: desc.protocol.clone(), base_url: desc.base_url.clone() });
        Ok((desc, true))
    }

    /// Remove one explicit external inference service registration. Returns its description when it was present;
    /// an invalid protocol or address is refused, and an absent registration changes nothing.
    pub fn remove_external_service(&mut self, protocol: &str, base_url: &str) -> std::result::Result<Option<ServiceDescription>, &'static str> {
        let desc = describe_service(protocol, base_url)?;
        let before = self.external_services.len();
        self.external_services.retain(|s| !(s.protocol == desc.protocol && s.base_url == desc.base_url));
        Ok((self.external_services.len() != before).then_some(desc))
    }

    /// Every registered external service with its derived model-list address. Registration never requests that list.
    pub fn external_service_descriptions(&self) -> Vec<ServiceDescription> {
        self.external_services.iter().filter_map(|s| s.description().ok()).collect()
    }

    /// Add a library root to the folders the person knows, unless it is there already (compared as [`dir_key`]: one
    /// folder, however it is spelled). Returns whether it was added. The active root is not changed.
    pub fn add_library_root(&mut self, root: &Path) -> bool {
        if self.library_roots.iter().any(|r| dir_key(r) == dir_key(root)) {
            return false;
        }
        self.library_roots.push(root.to_path_buf());
        true
    }

    /// Make `root` the active library and return the root that was active before. Nothing is moved and nothing is
    /// deleted: the old root stays in [`Settings::library_roots`], so the person can switch back and its files are
    /// still there. [`dir_key`] decides whether the root is already known, and the spelling the person chose is kept.
    pub fn activate_library(&mut self, root: &Path) -> Option<PathBuf> {
        let previous = self.active_library.clone();
        self.add_library_root(root);
        self.active_library = Some(root.to_path_buf());
        previous
    }

    /// The known root that is the same folder as `root`, with the spelling it is stored under.
    pub fn known_library_root(&self, root: &Path) -> Option<&PathBuf> {
        let key = dir_key(root);
        self.library_roots.iter().find(|r| dir_key(r) == key)
    }

    /// Take a folder out of the known roots without touching it (issue #292: a folder picked by mistake had no way out
    /// of the list). The folder and every file in it stay exactly where they are — Plinth only stops listing it. The
    /// folder in use is never removed: it is where the library is now, and [`Settings::validate`] would put it back
    /// anyway; the person switches to another folder first. Returns whether the list changed.
    pub fn forget_library_root(&mut self, root: &Path) -> bool {
        let key = dir_key(root);
        if self.active_library.as_deref().is_some_and(|a| dir_key(a) == key) {
            return false;
        }
        let before = self.library_roots.len();
        self.library_roots.retain(|r| dir_key(r) != key);
        self.library_roots.len() != before
    }

    /// Return to the automatic folder choice (issue #292): undo of a first-run pick made from Plinth's default clears the
    /// explicit `active_library`, so a later start follows this PC's default again instead of pinning the old folder. The
    /// known roots and every file on disk stay exactly as they are. Returns the folder that was explicitly active before.
    pub fn use_automatic_library(&mut self) -> Option<PathBuf> {
        self.active_library.take()
    }

    /// Normalise and check. Called on load and before every save.
    pub fn validate(&mut self) -> Result<()> {
        if self.gateway_port == 0 {
            return Err(Error::Settings("gateway_port must not be 0".into()));
        }
        if let Some(wait) = self.gateway.auto_load_wait_secs {
            if !(1..=3600).contains(&wait) {
                return Err(Error::Settings(format!(
                    "gateway.auto_load_wait_secs must be between 1 and 3600 seconds, and {wait} was given"
                )));
            }
        }
        let mut services: Vec<ExternalService> = Vec::new();
        for service in std::mem::take(&mut self.external_services) {
            let desc = service.description().map_err(|msg| Error::Settings(format!("external service: {msg}")))?;
            if !services.iter().any(|s| s.protocol == desc.protocol && s.base_url == desc.base_url) {
                services.push(ExternalService { protocol: desc.protocol, base_url: desc.base_url });
            }
        }
        self.external_services = services;
        let mut eps = Vec::new();
        for e in &self.endpoints {
            let e = e.trim().trim_end_matches('/').to_string();
            if !(e.starts_with("https://") || e.starts_with("http://")) || e.len() < 9 {
                return Err(Error::Settings(format!("endpoint {e:?} must start with http:// or https://")));
            }
            if !eps.contains(&e) {
                eps.push(e);
            }
        }
        if eps.is_empty() {
            eps = DEFAULT_ENDPOINTS.iter().map(|s| s.to_string()).collect();
        }
        self.endpoints = eps;
        let mut mirrors: Vec<String> = Vec::new();
        for m in &self.github_mirrors {
            let m = m.trim().trim_end_matches('/').to_string();
            if !(m.starts_with("https://") || m.starts_with("http://")) || m.len() < 9 {
                return Err(Error::Settings(format!("GitHub mirror {m:?} must start with http:// or https://")));
            }
            if !mirrors.contains(&m) {
                mirrors.push(m);
            }
        }
        self.github_mirrors = mirrors;
        if let Some(p) = &self.proxy {
            let p = p.trim();
            self.proxy = (!p.is_empty()).then(|| p.to_string());
        }
        if let Some(t) = &self.hf_token {
            let t = t.trim();
            self.hf_token = (!t.is_empty()).then(|| t.to_string());
        }
        if let Some(t) = &self.modelscope_token {
            let t = t.trim();
            self.modelscope_token = (!t.is_empty()).then(|| t.to_string());
        }
        // The ModelScope counterpart of `endpoints`: same shape check, same de-duplication. An empty list
        // is allowed (it is the stored form of every older settings file, and of "no ModelScope base
        // configured"); `source_plan` fills the official base in only when the chosen order needs one.
        let mut ms_eps = Vec::new();
        for e in &self.modelscope_endpoints {
            let e = e.trim().trim_end_matches('/').to_string();
            if e.is_empty() {
                continue;
            }
            if !(e.starts_with("https://") || e.starts_with("http://")) || e.len() < 9 {
                return Err(Error::Settings(format!("ModelScope endpoint {e:?} must start with http:// or https://")));
            }
            if !ms_eps.contains(&e) {
                ms_eps.push(e);
            }
        }
        self.modelscope_endpoints = ms_eps;
        if self.source_order.needs_modelscope() && self.modelscope_endpoints.is_empty() {
            self.modelscope_endpoints = DEFAULT_MODELSCOPE_ENDPOINTS.iter().map(|s| s.to_string()).collect();
        }
        // The known roots are one folder each, however they are spelled (a trailing separator, a short 8.3 name on
        // Windows, a junction): the active root is one of them and is added when it is missing.
        let mut roots: Vec<PathBuf> = Vec::new();
        for r in std::mem::take(&mut self.library_roots) {
            if !roots.iter().any(|k| dir_key(k) == dir_key(&r)) {
                roots.push(r);
            }
        }
        self.library_roots = roots;
        if let Some(active) = &self.active_library {
            if !self.library_roots.iter().any(|r| dir_key(r) == dir_key(active)) {
                self.library_roots.push(active.clone());
            }
        }
        self.sync_lan();
        self.remote.validate()?;
        if let Some(n) = self.chat.max_tokens {
            if !(1..=MAX_CHAT_TOKENS).contains(&n) {
                return Err(Error::Settings(format!("chat.max_tokens must be between 1 and {MAX_CHAT_TOKENS}, or empty for no limit")));
            }
        }
        if let Some(n) = self.downloads.parallel_files {
            if !(1..=crate::download::MAX_PARALLEL_FILES).contains(&n) {
                return Err(Error::Settings(format!("downloads.parallel_files must be between 1 and {}", crate::download::MAX_PARALLEL_FILES)));
            }
        }
        if let Some(n) = self.downloads.range_requests {
            if !(1..=crate::download::MAX_CHUNK_CONCURRENCY).contains(&n) {
                return Err(Error::Settings(format!("downloads.range_requests must be between 1 and {}", crate::download::MAX_CHUNK_CONCURRENCY)));
            }
        }
        self.telemetry = false;
        // The engine and conversion numbers: 0 is "Plinth's default", anything else is checked here so a typed value that
        // cannot hold anything is refused at the settings screen instead of in the middle of a conversion.
        check_mib("conversion_working_set_mib", &mut self.conversion_working_set_mib, 512)?;
        check_mib("conversion_private_mib", &mut self.conversion_private_mib, 512)?;
        // "Not now" on an MTP notice: lower-case hex digests only, no duplicates, the newest 256 kept.
        let mut not_now: Vec<String> = Vec::new();
        for d in self.mtp_not_now.drain(..) {
            let d = d.trim().to_ascii_lowercase();
            if d.len() == 64 && d.bytes().all(|b| b.is_ascii_hexdigit()) && !not_now.contains(&d) {
                not_now.push(d);
            }
        }
        if not_now.len() > 256 {
            not_now.drain(..not_now.len() - 256);
        }
        self.mtp_not_now = not_now;
        if self.engine_ready_timeout_secs != 0 && !(30..=86_400).contains(&self.engine_ready_timeout_secs) {
            return Err(Error::Settings(format!(
                "engine_ready_timeout_secs must be 0 (Plinth's default) or a number of seconds from 30 to 86400; it is {}",
                self.engine_ready_timeout_secs
            )));
        }
        Ok(())
    }

    /// The source bases a model download tries, in order (issue #80): the chosen order over the two
    /// endpoint lists. With the default order this is the Hugging Face endpoints alone — the exact
    /// historical behaviour. When an order names ModelScope but no base was configured, the official
    /// ModelScope base stands in, so the choice still means what the UI said it meant.
    pub fn source_plan(&self) -> Vec<crate::download::source::SourceEndpoint> {
        let mut ms: Vec<String> = self.modelscope_endpoints.clone();
        let mut out = Vec::new();
        for kind in self.source_order.kinds() {
            match kind {
                SourceKind::HuggingFace => {
                    for e in &self.endpoints {
                        out.push(crate::download::source::SourceEndpoint { kind: *kind, endpoint: e.clone() });
                    }
                }
                SourceKind::ModelScope => {
                    if ms.is_empty() {
                        ms = DEFAULT_MODELSCOPE_ENDPOINTS.iter().map(|s| s.to_string()).collect();
                    }
                    for e in &ms {
                        out.push(crate::download::source::SourceEndpoint { kind: *kind, endpoint: e.clone() });
                    }
                }
            }
        }
        out
    }

    /// Switches remote access on. Generates the inference key the first time (never replaces an
    /// existing one) and, when `listen` is given, sets the listen address. Returns true when a key
    /// was generated, so the caller can show it once.
    ///
    /// This is the pre-0.1.7 meaning of "remote access": keys required. New code turns the LAN mode on with
    /// [`enable_lan`](Self::enable_lan), which needs no key unless asked for.
    pub fn enable_remote(&mut self, listen: Option<IpAddr>) -> Result<bool> {
        if let Some(ip) = listen {
            self.remote.listen = ip.to_string();
        }
        self.lan.enabled = true;
        self.lan.require_key = true;
        self.remote.enabled = true;
        let generated = self.remote.access_key.is_none();
        self.remote.ensure_keys()?;
        self.validate()?;
        Ok(generated)
    }

    /// Turns the LAN mode of 0.1.7 on or off. Off (the default) means loopback only. On binds `0.0.0.0` and accepts
    /// private LAN addresses; with `require_key` false (the default the owner chose) they need no key, which is the
    /// deliberate convenience mode the warning in the app and the admin page is about. Returns the access key to show
    /// once when `require_key` is on, or `None` in no-key mode where the key is not needed.
    pub fn enable_lan(&mut self, on: bool, require_key: bool) -> Result<Option<String>> {
        self.lan.enabled = on;
        self.lan.require_key = on && require_key;
        // Set before `sync_lan`: its legacy rule reads `remote.enabled` as "a file from 0.1.6", which an explicit off is not.
        self.remote.enabled = on;
        if !on {
            self.remote.management_remote = false;
        }
        self.sync_lan();
        if on && self.lan.require_key {
            if self.remote.access_key.is_none() {
                self.remote.access_key = Some(generate_access_key()?);
            }
            self.validate()?;
            return Ok(self.remote.access_key.clone());
        }
        self.validate()?;
        Ok(None)
    }

    /// One truth for "LAN mode" and "remote access": the newer `lan` block decides when it says on, the older
    /// `remote.enabled` still means the same thing and is read as "LAN on, keys required". A key written as
    /// `lan.key` moves into `remote.access_key`, which is the field the rest of the program (and the credential store)
    /// already keeps.
    fn sync_lan(&mut self) {
        if !self.lan.enabled && self.remote.enabled {
            // A settings file from 0.1.6 and earlier (or a caller of the old switch): keys stay required.
            self.lan.enabled = true;
            self.lan.require_key = true;
        }
        if self.lan.enabled {
            self.remote.enabled = true;
            self.remote.listen = "0.0.0.0".into();
            if let Some(k) = self.lan.key.take() {
                self.remote.access_key = Some(k);
            }
        } else {
            self.remote.enabled = false;
            self.remote.management_remote = false;
            self.remote.listen = DEFAULT_REMOTE_LISTEN.into();
        }
    }
}

pub const DEFAULT_REMOTE_LISTEN: &str = "127.0.0.1";
/// Request bodies up to 64 MiB when remote access is on: an inference body carries a base64 image (+33 %), and a remote client
/// had no way to send one the local client can.
pub const DEFAULT_REMOTE_MAX_BODY_MIB: u32 = 64;
pub const DEFAULT_AUTH_FAILURES_PER_MINUTE: u32 = 10;
/// The longest answer the chat setting accepts (a very long context, nothing the engines offer at their default length).
pub const MAX_CHAT_TOKENS: u32 = 1_048_576;

/// The built-in chat. A field left empty means "the engine decides", as described on each one.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ChatSettings {
    /// Longest answer in tokens. `None` sends no `max_tokens` at all, so the engine writes until the model's context is full.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    /// Ask the model to show its thinking before the answer. `None` asks for it (the default): a model whose chat template has
    /// no such switch simply ignores the request.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking: Option<bool>,
}

/// The unified API (`/v1/chat/completions`, `/v1/messages`) as outside clients meet it. A field left at its default keeps
/// the request's own say.
#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ApiSettings {
    /// An API request that says nothing about reasoning gets no thinking. Off (the default) leaves the decision to the
    /// request: a client asks with `reasoning_effort: "none"`, `chat_template_kwargs: {"enable_thinking": false}` or
    /// Anthropic's `thinking: {"type": "disabled"}` (see `plinth_engines::thinking`). On, every unasked request asks
    /// the engine for no reasoning; a request that asks for thinking still gets it.
    pub thinking_off_by_default: bool,
}

/// Who may start an instance from a request, and how long one request waits for it
/// (`docs/instances-v1.md` sections 5.3 and 6.2). Two gateway-side values, not per-instance fields:
/// they describe who may ask and how long a request waits, while the per-instance `auto_load` is
/// the person's authorisation for that one instance. Both must agree.
///
/// A field left at `None` is "not set here": the library's `autoload.json` answers instead, and
/// when that carries no value either, the 0.1.7 default does (`allow_remote` false, a request waits
/// 120 seconds). So a first run behaves exactly as 0.1.7 did.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct GatewaySettings {
    /// A request from another device may start an instance (0.1.7's `allow_remote`). Off when unset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_load_remote: Option<bool>,
    /// How long a request waits for the instance it started to become ready, in seconds (0.1.7's
    /// `timeout_secs`). 120 when unset. A timed-out request is answered `load_timeout` and the start
    /// goes on in the background.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_load_wait_secs: Option<u64>,
}

/// How much of the line the downloader uses. A field left empty keeps the downloader's default.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct DownloadSettings {
    /// Files fetched at the same time. `None` = 2 (`plinth_runtime::download::DEFAULT_PARALLEL_FILES`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parallel_files: Option<u32>,
    /// `Range` requests per file. `None` = 4 (`plinth_runtime::download::DEFAULT_CHUNK_CONCURRENCY`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub range_requests: Option<u32>,
}

/// The LAN mode of 0.1.7 (owner decision): reachable from private LAN addresses, optionally without a key.
///
/// Off by default. On by default *without* a key: that is the deliberate convenience mode the app and the admin page
/// warn about, not an oversight. `require_key` restores the 0.1.6 rule (an access key for `/v1`, a management key for
/// `/plinth/v1`), `key` is an optional access key accepted here and moved into `remote.access_key` on load.
///
/// Only private source addresses are accepted even when bound to `0.0.0.0` (10/8, 172.16/12, 192.168/16 and IPv6
/// ULA/link-local), so a machine behind a router is not opened to the internet by accident.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LanSettings {
    /// Devices on the local network may use the gateway.
    pub enabled: bool,
    /// They must send a key, as in 0.1.6. Off by default: the owner asked for no mandatory keys.
    pub require_key: bool,
    /// Optional access key for the key mode. Kept in `remote.access_key` after a load, so the credential store holds one copy.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

impl Default for LanSettings {
    fn default() -> Self {
        LanSettings { enabled: false, require_key: false, key: None }
    }
}

impl fmt::Debug for LanSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LanSettings")
            .field("enabled", &self.enabled)
            .field("require_key", &self.require_key)
            .field("key", &self.key.as_ref().map(|_| "<hidden>"))
            .finish()
    }
}

/// Remote gateway access (ADR 0002, "Gateway"). Everything defaults to the safe value: off,
/// loopback only, a key needed for every request once it is on, management API not reachable
/// from other devices.
///
/// The keys are secrets: `Debug` hides them and nothing in Plinth logs them.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RemoteSettings {
    /// Remote mode: every request needs the access key.
    pub enabled: bool,
    /// Address the gateway binds: `127.0.0.1`, `0.0.0.0`, or the IP of one local network interface.
    pub listen: String,
    /// Key for the inference API (32 random bytes, base64url). Generated on first enable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub access_key: Option<String>,
    /// Requests from this PC (loopback) need no key. Off by default: once remote mode is on, the
    /// key is required for everyone.
    pub loopback_exempt: bool,
    /// Lets other devices use the management API (`/plinth/v1/...`: load, switch, stop models).
    pub management_remote: bool,
    /// Key for the management API. Separate from `access_key`; generated when it is first needed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub management_key: Option<String>,
    /// Request body size limit in MiB.
    pub max_body_mib: u32,
    /// Wrong keys one address may try per minute before it gets 429.
    pub auth_failures_per_minute: u32,
}

impl Default for RemoteSettings {
    fn default() -> Self {
        RemoteSettings {
            enabled: false,
            listen: DEFAULT_REMOTE_LISTEN.into(),
            access_key: None,
            loopback_exempt: false,
            management_remote: false,
            management_key: None,
            max_body_mib: DEFAULT_REMOTE_MAX_BODY_MIB,
            auth_failures_per_minute: DEFAULT_AUTH_FAILURES_PER_MINUTE,
        }
    }
}

impl fmt::Debug for RemoteSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteSettings")
            .field("enabled", &self.enabled)
            .field("listen", &self.listen)
            .field("access_key", &self.access_key.as_ref().map(|_| "<hidden>"))
            .field("loopback_exempt", &self.loopback_exempt)
            .field("management_remote", &self.management_remote)
            .field("management_key", &self.management_key.as_ref().map(|_| "<hidden>"))
            .field("max_body_mib", &self.max_body_mib)
            .field("auth_failures_per_minute", &self.auth_failures_per_minute)
            .finish()
    }
}

impl RemoteSettings {
    pub fn listen_ip(&self) -> Result<IpAddr> {
        self.listen.trim().parse().map_err(|_| {
            Error::Settings(format!(
                "remote.listen {:?} is not an IP address (use 127.0.0.1, 0.0.0.0 or the address of one network adapter)",
                self.listen
            ))
        })
    }

    /// Generates the keys that are missing: the inference key when remote mode is on, the
    /// management key when management is allowed remotely. Existing keys are kept.
    pub fn ensure_keys(&mut self) -> Result<()> {
        if self.enabled && self.access_key.is_none() {
            self.access_key = Some(generate_access_key()?);
        }
        if self.enabled && self.management_remote && self.management_key.is_none() {
            self.management_key = Some(generate_access_key()?);
        }
        Ok(())
    }

    /// Replaces the inference key with a new one and returns it.
    pub fn rotate_access_key(&mut self) -> Result<String> {
        let k = generate_access_key()?;
        self.access_key = Some(k.clone());
        Ok(k)
    }

    /// Stores the access key the person typed (0.1.9), after [`custom_access_key`] has checked and normalised it. The
    /// same rule as the settings screens: 16 to 128 printable ASCII characters without spaces. A key equal to the
    /// management key is refused, as a settings load would refuse it. Nothing is logged: the error names the rule, never
    /// the value.
    pub fn set_access_key(&mut self, typed: &str) -> Result<()> {
        let key = custom_access_key(typed)?;
        if self.management_key.as_deref() == Some(key.as_str()) {
            return Err(Error::Settings("remote.access_key must differ from remote.management_key".into()));
        }
        self.access_key = Some(key);
        Ok(())
    }

    /// A management key must never grant control to a holder of the chat key.
    pub fn set_management_key(&mut self, typed: &str) -> Result<()> {
        let key = custom_management_key(typed)?;
        if self.access_key.as_deref() == Some(key.as_str()) {
            return Err(Error::Settings("remote.management_key must differ from remote.access_key".into()));
        }
        self.management_key = Some(key);
        Ok(())
    }

    /// Replaces the management key with a new one and returns it.
    pub fn rotate_management_key(&mut self) -> Result<String> {
        let k = generate_access_key()?;
        self.management_key = Some(k.clone());
        Ok(k)
    }

    fn validate(&mut self) -> Result<()> {
        self.listen = self.listen.trim().to_string();
        self.listen_ip()?;
        for k in [&mut self.access_key, &mut self.management_key] {
            if let Some(v) = k.as_ref() {
                let v = v.trim();
                *k = (!v.is_empty()).then(|| v.to_string());
            }
        }
        for (name, k) in [("access_key", &self.access_key), ("management_key", &self.management_key)] {
            if let Some(k) = k {
                if k.len() < 16 || k.chars().any(|c| c.is_whitespace() || c.is_control()) {
                    return Err(Error::Settings(format!("remote.{name} must be at least 16 characters without spaces")));
                }
            }
        }
        if self.management_key.is_some() && self.management_key == self.access_key {
            return Err(Error::Settings("remote.management_key must differ from remote.access_key".into()));
        }
        if !(1..=1024).contains(&self.max_body_mib) {
            return Err(Error::Settings("remote.max_body_mib must be between 1 and 1024".into()));
        }
        if !(1..=1000).contains(&self.auth_failures_per_minute) {
            return Err(Error::Settings("remote.auth_failures_per_minute must be between 1 and 1000".into()));
        }
        Ok(())
    }
}

/// Shortest custom access key the settings screens accept. The generated key is 43 characters, so an auto-generated
/// key always passes.
pub const MIN_CUSTOM_ACCESS_KEY: usize = 16;
/// Longest custom access key accepted: a bound on a pasted blob, well above any key shaped like the generated one.
pub const MAX_CUSTOM_ACCESS_KEY: usize = 128;

/// Checks and normalises a key a person typed for the LAN access key (0.1.9).
///
/// The rule is deliberately strict and easy to explain: **16 to 128 printable ASCII characters (0x21–0x7E), no spaces**.
/// It keeps the key a single HTTP header token (`Authorization: Bearer …`, `x-api-key: …`), so nothing can mangle it on
/// the way (a space, a line break, a non-ASCII character or a control character would), and 16 characters is far more
/// than a guessable value while staying easy to type. Weak values (empty, whitespace only, too short) are refused, and
/// the error names the rule only: the typed value is never repeated, logged or stored on failure.
pub fn custom_access_key(typed: &str) -> Result<String> {
    let key = typed.trim();
    if key.len() < MIN_CUSTOM_ACCESS_KEY {
        return Err(Error::Settings(format!(
            "remote.access_key must be at least {MIN_CUSTOM_ACCESS_KEY} printable characters without spaces"
        )));
    }
    if key.len() > MAX_CUSTOM_ACCESS_KEY {
        return Err(Error::Settings(format!(
            "remote.access_key must be at most {MAX_CUSTOM_ACCESS_KEY} characters"
        )));
    }
    if !key.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        return Err(Error::Settings("remote.access_key must be printable ASCII characters without spaces or control characters".into()));
    }
    Ok(key.to_string())
}

/// Keep the admin page's stronger minimum and the access key's HTTP header restrictions.
pub fn custom_management_key(typed: &str) -> Result<String> {
    let key = typed.trim();
    if !(20..=128).contains(&key.len()) || !key.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        return Err(Error::Settings("remote.management_key must be 20 to 128 printable ASCII characters without spaces".into()));
    }
    Ok(key.to_owned())
}

/// 32 random bytes from the operating system, base64url without padding (43 characters).
pub fn generate_access_key() -> Result<String> {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).map_err(|e| Error::Internal(format!("the system random number generator failed: {e}")))?;
    Ok(base64url(&b))
}

/// base64url (RFC 4648 section 5) without padding.
pub fn base64url(bytes: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity((bytes.len() * 4).div_ceil(3));
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(A[(n >> 18) as usize & 63] as char);
        out.push(A[(n >> 12) as usize & 63] as char);
        if c.len() > 1 {
            out.push(A[(n >> 6) as usize & 63] as char);
        }
        if c.len() > 2 {
            out.push(A[n as usize & 63] as char);
        }
    }
    out
}

/// What loading did with the secrets (see [`SettingsStore::load_report`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SecretsReport {
    /// Plain values found in `settings.json` that now live in the secret store and were removed from the file.
    pub migrated: Vec<String>,
    /// Secrets that could not be moved or read: the secret name and why. A plain value that could not be moved stays in the file.
    pub failed: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
pub struct SettingsStore {
    path: PathBuf,
    secrets: Option<Arc<dyn SecretStore>>,
    /// Startup can fall back to defaults. Those defaults must never replace a profile we failed to load.
    load_failed: Arc<AtomicBool>,
    // All clones belong to one editor. A stale editor must reopen before writing again.
    baseline: Arc<std::sync::Mutex<Option<[u8; 32]>>>,
    /// Set when a secret could not be read: a save then leaves the stored entries alone instead of deleting what it never saw.
    unreadable: Arc<AtomicBool>,
}

/// The three secrets of a [`Settings`], by store name.
fn secret_fields(s: &mut Settings) -> [(&'static str, &mut Option<String>); 4] {
    [
        (HF_TOKEN, &mut s.hf_token),
        (MODELSCOPE_TOKEN, &mut s.modelscope_token),
        (REMOTE_ACCESS_KEY, &mut s.remote.access_key),
        (REMOTE_MANAGEMENT_KEY, &mut s.remote.management_key),
    ]
}

impl SettingsStore {
    /// Settings in a plain file with the secrets inside it (tests, fixtures, tools given an explicit file).
    pub fn at(path: impl Into<PathBuf>) -> SettingsStore {
        SettingsStore {
            path: path.into(),
            secrets: None,
            load_failed: Arc::new(AtomicBool::new(false)),
            baseline: Default::default(),
            unreadable: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Keep the token and the keys in `secrets` instead of in the file.
    pub fn with_secrets(mut self, secrets: Arc<dyn SecretStore>) -> SettingsStore {
        self.secrets = Some(secrets);
        self
    }

    pub fn has_secret_store(&self) -> bool {
        self.secrets.is_some()
    }

    /// `%APPDATA%\Plinth\settings.json`. Without `APPDATA` (not Windows) it falls back to
    /// `$XDG_CONFIG_HOME` or `~/.config`.
    ///
    /// The desktop app and the command line use the same folder, so they share one `settings.json` and one library list.
    /// `PLINTH_DATA_DIR` replaces the folder for both (throw-away profiles in tests and proofs); a throw-away profile
    /// without `PLINTH_CRED_TARGET` keeps its secrets in its own files, never in the real credential entries.
    pub fn default_location() -> Result<SettingsStore> {
        let store = SettingsStore::at(data_dir()?.join("settings.json"));
        // The real user profile keeps its token and keys in the operating system's credential store.
        let fixture_profile = std::env::var_os("PLINTH_DATA_DIR").is_some() && std::env::var_os("PLINTH_CRED_TARGET").is_none();
        Ok(if !fixture_profile { store.with_secrets(Arc::new(CredentialStore::for_user())) } else { store })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The record that remote access was switched on and saved.
    fn confirmed_path(&self) -> PathBuf {
        self.path.with_extension("json.remote-confirmed")
    }

    /// Withdraws the confirmation of "remote access is on". Done before every save, so that a save that fails, or an app that
    /// ends in the middle of one, leaves no confirmation behind. Two independent withdrawals are tried:
    ///
    /// * the revoke counter in the secret store goes up by one (a record only counts when its own counter is newer, see
    ///   [`remote_confirmed`](Self::remote_confirmed)), and
    /// * the record file is removed, or when it cannot be removed overwritten with a text that is not a confirmation (a delete
    ///   can work where a create cannot, a full disk for example).
    ///
    /// One of the two is enough: a record that stays behind then no longer counts. An error means neither worked, so the
    /// withdrawal could not be written down anywhere and the caller must not rely on a restart to close what it is closing.
    pub fn revoke_remote_confirmation(&self) -> Result<()> {
        let counter = self.secrets.as_ref().map(|_| self.raise_revoke_counter());
        let record = self.withdraw_record();
        match (counter, record) {
            (Some(Ok(())), _) | (_, Ok(())) => Ok(()),
            (c, Err(r)) => Err(Error::RemoteRevokeUnwritten(match c {
                Some(Err(c)) => format!("the record: {r}; the credential store: {c}"),
                _ => r.to_string(),
            })),
        }
    }

    /// The record file removed, or overwritten with a text that confirms nothing.
    fn withdraw_record(&self) -> Result<()> {
        let p = self.confirmed_path();
        match std::fs::remove_file(&p) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(_) => {}
        }
        std::fs::write(&p, b"revoked\n").at(&p)
    }

    /// The revoke counter as the store has it: 0 when there is none, an error when the store cannot be read. A value that is not
    /// a number counts as the largest one, so nothing is confirmed against it.
    fn revoke_counter(&self) -> Result<u64> {
        let Some(store) = &self.secrets else { return Ok(0) };
        Ok(store.get(REMOTE_REVOKE)?.map_or(0, |v| v.trim().parse().unwrap_or(u64::MAX)))
    }

    fn raise_revoke_counter(&self) -> Result<()> {
        let Some(store) = &self.secrets else { return Ok(()) };
        let next = self.revoke_counter()?.saturating_add(1);
        store.set(REMOTE_REVOKE, &next.to_string())
    }

    /// Records that "remote access is on" reached the file: written and flushed after the settings were saved. The record
    /// carries a counter one above the store's revoke counter, so any later withdrawal (which raises that counter) outdates it.
    /// With a secret store whose counter cannot be read no record is written: nothing could be compared with it.
    pub fn confirm_remote(&self) -> Result<()> {
        use std::io::Write;
        let p = self.confirmed_path();
        let counter = self.revoke_counter()?.saturating_add(1);
        let mut f = std::fs::File::create(&p).at(&p)?;
        f.write_all(CONFIRMED).at(&p)?;
        f.write_all(format!("counter {counter}\n").as_bytes()).at(&p)?;
        f.sync_all().at(&p)
    }

    /// True only when the confirmation record is there and says so, and, with a secret store, its counter is newer than the
    /// store's revoke counter. A start accepts "remote access is on" from the settings file only with it: a missing, damaged,
    /// unreadable, withdrawn or outdated record, a store that cannot be read, and a file that says "on" for a switch the user
    /// turned off whose off state could not be written, all read as "not confirmed", which means closed. So a valid old record
    /// that can be neither removed nor overwritten does not keep remote access open across a restart as long as the revoke
    /// counter could be raised.
    pub fn remote_confirmed(&self) -> bool {
        let Ok(bytes) = std::fs::read(self.confirmed_path()) else { return false };
        let Some(rest) = bytes.strip_prefix(CONFIRMED) else { return false };
        let record: Option<u64> = if rest.is_empty() {
            Some(0) // the record of a version that kept no counter
        } else {
            std::str::from_utf8(rest).ok().and_then(|t| t.trim().strip_prefix("counter ")).and_then(|n| n.trim().parse().ok())
        };
        let Some(record) = record else { return false };
        if self.secrets.is_none() {
            return true;
        }
        self.revoke_counter().is_ok_and(|revoked| record > revoked)
    }
    /// Defaults when the file does not exist yet.
    pub fn load(&self) -> Result<Settings> {
        self.load_report().map(|(s, _)| s)
    }

    /// [`load`](Self::load) and what it did with the secrets. With a secret store: a plain token or key found in the file is
    /// written to the store, read back, and only then removed from the file (a value that could not be moved stays where it was,
    /// nothing is lost); the other secrets are read from the store.
    pub fn load_report(&self) -> Result<(Settings, SecretsReport)> {
        self.profile_lock().and_then(|_lock| self.read_settings()).inspect_err(|_| self.load_failed.store(true, Ordering::SeqCst))
    }

    // Never remove this sidecar: renaming settings.json must not change the lock identity.
    // Readers also migrate credentials and must not observe a partially applied save.
    fn profile_lock(&self) -> Result<std::fs::File> {
        let path = self.path.with_extension("json.lock");
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).at(dir)?;
        }
        let file = std::fs::File::options().read(true).write(true).create(true).truncate(false).open(&path).at(&path)?;
        fs4::FileExt::lock(&file).at(&path)?;
        Ok(file)
    }

    fn fingerprint(bytes: &[u8]) -> [u8; 32] {
        use sha2::{Digest, Sha256};
        Sha256::digest(bytes).into()
    }

    fn read_settings(&self) -> Result<(Settings, SecretsReport)> {
        let mut report = SecretsReport::default();
        let bytes = match std::fs::read(&self.path) {
            Ok(b) => Some(b),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(Error::io(&self.path, e)),
        };
        let mut s: Settings = match &bytes {
            Some(b) => serde_json::from_slice(b).map_err(|source| Error::Json { path: self.path.clone(), source })?,
            None => Settings::default(),
        };
        self.baseline.lock().unwrap().get_or_insert_with(|| Self::fingerprint(bytes.as_deref().unwrap_or_default()));
        let Some(store) = &self.secrets else {
            s.validate()?;
            return Ok((s, report));
        };
        let mut keep_in_file: Vec<&'static str> = Vec::new();
        for (name, field) in secret_fields(&mut s) {
            match field.as_deref().map(str::trim).filter(|v| !v.is_empty()).map(str::to_string) {
                Some(plain) => {
                    let moved = store.set(name, &plain).and_then(|_| match store.get(name)? {
                        Some(back) if back == plain => Ok(()),
                        _ => Err(Error::Settings("the stored value could not be read back".into())),
                    });
                    match moved {
                        Ok(()) => report.migrated.push(name.to_string()),
                        Err(e) => {
                            report.failed.push((name.to_string(), e.to_string()));
                            keep_in_file.push(name);
                        }
                    }
                }
                None => {
                    *field = None;
                    match store.get(name) {
                        Ok(Some(v)) => *field = Some(v),
                        Ok(None) => {}
                        Err(e) => {
                            self.unreadable.store(true, Ordering::SeqCst);
                            report.failed.push((name.to_string(), e.to_string()));
                        }
                    }
                }
            }
        }
        s.validate()?;
        if !report.migrated.is_empty() {
            // Rewrite the file without the values that now live in the store.
            if let Err(e) = self.write_file(&s, &keep_in_file) {
                report.failed.push(("settings.json".into(), e.to_string()));
            }
        }
        Ok((s, report))
    }

    /// Write atomically (temp file in the same directory, then rename). With a secret store the token and the keys go to the store
    /// first (a failure there is an error and the file is not touched) and are left out of the file.
    /// After a load error this store and its clones refuse saves. Open a fresh store and load the profile again to recover.
    pub fn save(&self, settings: &Settings) -> Result<()> {
        let mut s = settings.clone();
        s.validate()?;
        let _lock = self.profile_lock()?;
        // Check before withdrawing confirmation or touching credentials. This covers a CLI
        // generator racing a desktop save, and a later compensating save after gateway failure.
        if let Some(expected) = *self.baseline.lock().unwrap() {
            let bytes = match std::fs::read(&self.path) {
                Ok(bytes) => bytes,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
                Err(e) => return Err(Error::io(&self.path, e)),
            };
            if Self::fingerprint(&bytes) != expected {
                return Err(Error::Settings("Settings changed in another process. Reopen the profile before saving.".into()));
            }
        }
        // The confirmation of "remote access is on" is withdrawn first, whatever this save says about it, and given back
        // only after the file is written (and only when the settings say on). If anything between fails or the process dies,
        // the next start finds no confirmation and starts with remote access closed. When the withdrawal cannot be written
        // down the save does not go ahead: the old file would then still be confirmed.
        self.revoke_remote_confirmation()?;
        // Keep the failed-save remote policy above, but leave the profile and its secrets alone.
        // A clone can still hold fallback settings even if another caller retries the read.
        if self.load_failed.load(Ordering::SeqCst) {
            return Err(Error::Settings(format!(
                "Could not load {}. Check the file and restart Plinth before saving changes.",
                self.path.display()
            )));
        }
        if let Some(store) = &self.secrets {
            // A file write can still fail after the credential store accepted a rotation.
            // Restore all changed credentials in reverse order while still holding the profile lock.
            let mut undo = Vec::new();
            let write = (|| {
                for (name, field) in secret_fields(&mut s) {
                    let previous = store.get(name);
                    if matches!(&previous, Ok(old) if old == field) {
                        continue;
                    }
                    if field.is_none() && self.unreadable.load(Ordering::SeqCst) {
                        continue;
                    }
                    let old = previous?;
                    match field.as_deref() {
                        Some(v) => store.set(name, v)?,
                        None => store.delete(name)?,
                    }
                    undo.push((name, old));
                }
                self.write_file(&s, &[])
            })();
            if let Err(error) = write {
                let mut restored = true;
                for (name, old) in undo.into_iter().rev() {
                    restored &= match old {
                        Some(v) => store.set(name, &v),
                        None => store.delete(name),
                    }.is_ok();
                }
                if !restored {
                    return Err(Error::Settings("Could not restore saved credentials. Check credentials before enabling remote access.".into()));
                }
                return Err(error);
            }
        } else {
            self.write_file(&s, &[])?;
        }
        if settings.remote.enabled {
            // A failure here leaves the settings saved and unconfirmed: this run keeps what the user switched on, the next
            // start does not (see `remote_confirmed`, which callers show as "survives a restart").
            let _ = self.confirm_remote();
        }
        Ok(())
    }

    /// The file, atomically. Secrets are left out when there is a store, except those named in `keep` (not moved yet).
    fn write_file(&self, s: &Settings, keep: &[&str]) -> Result<()> {
        let mut out = s.clone();
        if self.secrets.is_some() {
            for (name, field) in secret_fields(&mut out) {
                if !keep.contains(&name) {
                    *field = None;
                }
            }
        }
        let dir = self.path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        std::fs::create_dir_all(dir).at(dir)?;
        let tmp = self.path.with_extension("json.tmp");
        let json_error = |source| Error::Json { path: self.path.clone(), source };
        let mut value = serde_json::to_value(&out).map_err(json_error)?;
        if self.secrets.is_some() {
            // A key-only rotation otherwise writes identical JSON. Use a fresh opaque
            // revision, never a hash of the credentials, in the public file.
            let mut revision = [0; 16];
            getrandom::fill(&mut revision).map_err(|e| Error::Internal(format!("could not generate settings revision: {e}")))?;
            value["_revision"] = hex::encode(revision).into();
        }
        let data = serde_json::to_vec_pretty(&value).map_err(json_error)?;
        std::fs::write(&tmp, &data).at(&tmp)?;
        std::fs::rename(&tmp, &self.path).at(&self.path)?;
        *self.baseline.lock().unwrap() = Some(Self::fingerprint(&data));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rows 41 and 42: the chat's reply length and thinking are settings, and leaving them empty keeps the engine's own
    /// behaviour (no `max_tokens`, thinking asked for).
    /// Removing a model keeps no reference to it in the app's saved choices, and clears nothing else.
    #[test]
    fn a_removed_model_is_cleared_from_the_current_model_and_the_tutorial_choice() {
        let d = tempfile::tempdir().unwrap();
        let ui = serde_json::json!({
            "theme": "dark",
            "current_model": { "repo": "local/A", "file": "a.gguf", "engine": "llama_cpp" },
            "onboarding": { "done": true, "choices": { "model": { "repo": "local/A" } } }
        });
        std::fs::write(d.path().join("desktop-ui.json"), ui.to_string()).unwrap();
        assert_eq!(clear_model_references(d.path(), "local/A").unwrap(), ["current_model", "onboarding.choices.model"]);
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(d.path().join("desktop-ui.json")).unwrap()).unwrap();
        assert!(v.get("current_model").is_none(), "{v}");
        assert!(v["onboarding"]["choices"].get("model").is_none(), "{v}");
        assert_eq!(v["theme"], "dark", "the rest of the file is untouched");

        // another model's reference is left alone, and a file that names none is not rewritten
        std::fs::write(d.path().join("desktop-ui.json"), serde_json::json!({ "current_model": { "repo": "local/B" } }).to_string()).unwrap();
        assert!(clear_model_references(d.path(), "local/A").unwrap().is_empty());
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(d.path().join("desktop-ui.json")).unwrap()).unwrap();
        assert_eq!(v["current_model"]["repo"], "local/B");
        let mut ui = serde_json::json!({ "current_model": { "repo": "local/A", "revision": "r2" } });
        assert!(clear_model_selection(&mut ui, "local/A@r1").is_empty());
        assert_eq!(clear_model_selection(&mut ui, "local/A@r2"), ["current_model"]);
    }

    #[test]
    fn the_download_source_defaults_to_hugging_face_only_and_an_old_file_loads_the_same_way() {
        // Issue #80, second stage: the default order is the historical behaviour — Hugging Face
        // endpoints only, no ModelScope base consulted.
        let mut s = Settings::default();
        assert_eq!(s.source_order, crate::download::source::SourceOrder::HuggingFaceOnly);
        assert!(s.modelscope_endpoints.is_empty());
        assert_eq!(s.modelscope_token, None);
        s.validate().unwrap();
        assert!(s.modelscope_endpoints.is_empty(), "the default order fills in no ModelScope base");
        let plan = s.source_plan();
        assert!(plan.iter().all(|e| e.kind == crate::download::source::SourceKind::HuggingFace));
        assert_eq!(plan.iter().map(|e| e.endpoint.as_str()).collect::<Vec<_>>(), s.endpoints.iter().map(|e| e.as_str()).collect::<Vec<_>>());
        // a settings file written before these fields still loads, and gets the same defaults
        let old: Settings = serde_json::from_str(r#"{"gateway_port": 17999}"#).unwrap();
        assert_eq!(old.source_order, crate::download::source::SourceOrder::HuggingFaceOnly);
        assert!(old.modelscope_endpoints.is_empty());
        assert_eq!(old.modelscope_token, None);
        let json = serde_json::to_value(Settings::default()).unwrap();
        assert_eq!(json["source_order"], "huggingface_only");
        assert_eq!(json["modelscope_endpoints"], serde_json::json!([]));
        assert!(json.get("modelscope_token").is_none(), "no token, no key at all: {json}");
    }

    #[test]
    fn a_modelscope_order_without_a_configured_base_stands_in_the_official_one() {
        for (word, kinds) in [
            ("modelscope_first", vec![crate::download::source::SourceKind::ModelScope, crate::download::source::SourceKind::HuggingFace]),
            ("modelscope_only", vec![crate::download::source::SourceKind::ModelScope]),
            ("huggingface_first", vec![crate::download::source::SourceKind::HuggingFace, crate::download::source::SourceKind::ModelScope]),
        ] {
            let mut s = Settings::default();
            s.source_order = crate::download::source::SourceOrder::parse(word);
            s.validate().unwrap();
            assert_eq!(s.modelscope_endpoints, vec!["https://modelscope.cn".to_string()], "{word}");
            let got: Vec<crate::download::source::SourceKind> = s.source_plan().iter().map(|e| e.kind).collect();
            let mut want = Vec::new();
            for k in &kinds {
                let n = match k { crate::download::source::SourceKind::HuggingFace => s.endpoints.len(), crate::download::source::SourceKind::ModelScope => 1 };
                want.extend(std::iter::repeat(*k).take(n));
            }
            assert_eq!(got, want, "{word}");
        }
        // an order naming ModelScope over a configured base keeps that base, in order
        let mut s = Settings::default();
        s.source_order = crate::download::source::SourceOrder::ModelScopeFirst;
        s.modelscope_endpoints = vec!["https://ms1.example".into(), "https://ms2.example".into()];
        s.validate().unwrap();
        assert_eq!(s.modelscope_endpoints, vec!["https://ms1.example".to_string(), "https://ms2.example".to_string()]);
        assert_eq!(s.source_plan()[0].endpoint, "https://ms1.example");
        // a bad ModelScope base is refused like a bad Hugging Face endpoint
        let mut s = Settings::default();
        s.modelscope_endpoints = vec!["modelscope.cn".into()];
        assert!(s.validate().is_err());
    }

    #[test]
    fn the_modelscope_token_moves_to_the_secret_store_like_the_hf_one() {
        let d = tempfile::tempdir().unwrap();
        let (store, mem, _path) = with_memory_store(&d);
        let mut s = Settings::default();
        s.modelscope_token = Some("ms_TOKENvalue0123456789".into());
        store.save(&s).unwrap();
        assert_eq!(mem.get(crate::secrets::MODELSCOPE_TOKEN).unwrap().as_deref(), Some("ms_TOKENvalue0123456789"));
        let back = store.load().unwrap();
        assert_eq!(back.modelscope_token.as_deref(), Some("ms_TOKENvalue0123456789"));
        // and it is never written to the settings file
        let text = std::fs::read_to_string(store.path()).unwrap();
        assert!(!text.contains("ms_TOKEN"), "{text}");
        // a plain value in an old file is migrated the same way
        let d2 = tempfile::tempdir().unwrap();
        let file = d2.path().join("settings.json");
        std::fs::write(&file, r#"{"gateway_port":17870,"modelscope_token":"ms_PLAINtoken0123456789"}"#).unwrap();
        let store2 = SettingsStore::at(&file).with_secrets(Arc::new(crate::secrets::MemorySecrets::default()));
        let (s2, report) = store2.load_report().unwrap();
        assert_eq!(s2.modelscope_token.as_deref(), Some("ms_PLAINtoken0123456789"));
        assert!(report.migrated.contains(&"modelscope_token".to_string()), "{report:?}");
    }

    #[test]
    fn the_chat_settings_default_to_the_engine_deciding() {
        let mut s = Settings::default();
        assert_eq!(s.chat.max_tokens, None, "no limit from Plinth");
        assert_eq!(s.chat.thinking, None, "unset means ask for thinking (the default the audit asks for)");
        assert!(s.validate().is_ok());
        // a settings file written before these fields still loads and gets the same defaults
        let old: Settings = serde_json::from_str(r#"{"gateway_port": 17999}"#).unwrap();
        assert_eq!((old.chat.max_tokens, old.chat.thinking), (None, None));
        assert_eq!((old.downloads.parallel_files, old.downloads.range_requests), (None, None));
        // a number is kept, an empty file is written without the keys at all
        let mut s = Settings::default();
        s.chat.max_tokens = Some(4096);
        s.chat.thinking = Some(false);
        s.validate().unwrap();
        let json = serde_json::to_value(&s).unwrap();
        assert_eq!(json["chat"]["max_tokens"], 4096);
        assert_eq!(json["chat"]["thinking"], false);
        let empty = serde_json::to_value(Settings::default()).unwrap();
        assert_eq!(empty["chat"], serde_json::json!({}), "empty means the default, so nothing is written");
    }

    /// Issue #104 item 3: the API default for reasoning is a setting, and it is off unless the person turns it on — a
    /// request only gets what it asks for.
    #[test]
    fn the_api_default_for_reasoning_is_off_and_only_then_written() {
        let s = Settings::default();
        assert!(!s.api.thinking_off_by_default, "off by default: only a request that asks gets no thinking");
        assert_eq!(serde_json::to_value(&s).unwrap()["api"], serde_json::json!({"thinking_off_by_default": false}));
        // an older settings file without the key loads with the default
        let old: Settings = serde_json::from_str(r#"{"gateway_port": 17999}"#).unwrap();
        assert!(!old.api.thinking_off_by_default);
        // the switch survives a save and a load, and is what the command line reads from the same file
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("settings.json");
        let mut s = Settings::default();
        s.api.thinking_off_by_default = true;
        std::fs::write(&file, serde_json::to_vec(&s).unwrap()).unwrap();
        assert!(configured_api_thinking_off_in(&file));
        // and a file that has no switch says off, whatever else it holds
        std::fs::write(&file, br#"{"gateway_port": 17870}"#).unwrap();
        assert!(!configured_api_thinking_off_in(&file));
    }

    #[test]
    fn a_reply_length_outside_one_to_the_maximum_is_refused() {
        for bad in [0, MAX_CHAT_TOKENS + 1] {
            let mut s = Settings::default();
            s.chat.max_tokens = Some(bad);
            assert!(s.validate().is_err(), "{bad}");
        }
        let mut s = Settings::default();
        s.chat.max_tokens = Some(MAX_CHAT_TOKENS);
        assert!(s.validate().is_ok());
    }

    /// Row 73: a remote client may send the image a local client can (64 MiB), and the 1 to 1024 MiB range is unchanged.
    #[test]
    fn the_remote_body_default_is_sixty_four_mib_within_the_same_range() {
        assert_eq!(DEFAULT_REMOTE_MAX_BODY_MIB, 64);
        assert_eq!(RemoteSettings::default().max_body_mib, 64);
        for (v, ok) in [(0, false), (1, true), (64, true), (1024, true), (1025, false)] {
            let mut s = Settings::default();
            s.remote.max_body_mib = v;
            assert_eq!(s.validate().is_ok(), ok, "{v}");
        }
    }

    #[test]
    fn mtp_not_now_keeps_only_lower_case_hex_digests_once() {
        let mut s = Settings::default();
        s.mtp_not_now = vec!["AB".repeat(32), "ab".repeat(32), "not-hex".into(), String::new()];
        s.validate().unwrap();
        assert_eq!(s.mtp_not_now, vec!["ab".repeat(32)], "one lower-case digest, the duplicates and the junk dropped");
        // the field is optional in an older settings.json
        let old: Settings = serde_json::from_str(r#"{"schema": 1}"#).unwrap();
        assert!(old.mtp_not_now.is_empty());
    }

    #[test]
    fn the_engine_numbers_are_read_from_the_file_and_zero_is_the_default() {
        // the plain, secret-free fields plinth-engines reads without opening the credential store
        let v: serde_json::Value = serde_json::from_str(r#"{"conversion_working_set_mib": 12288, "conversion_private_mib": 0, "engine_ready_timeout_secs": 3600}"#).unwrap();
        let l = EngineLimits::of(&v);
        assert_eq!((l.conversion_working_set_mib, l.conversion_private_mib, l.ready_timeout_secs), (Some(12288), None, Some(3600)));
        assert_eq!(l.ready_timeout(), std::time::Duration::from_secs(3600));
        assert_eq!(EngineLimits::of(&serde_json::json!({})), EngineLimits::default());
        // a value that cannot hold anything is refused at save/load, not in the middle of a conversion
        let mut s = Settings::default();
        s.conversion_working_set_mib = 100;
        assert!(s.validate().is_err());
        s.conversion_working_set_mib = 0;
        s.engine_ready_timeout_secs = 5;
        assert!(s.validate().is_err());
        s.engine_ready_timeout_secs = 1800;
        s.conversion_private_mib = 24576;
        s.validate().unwrap();
        // an old file without the keys still loads, and a 0 in it is Plinth's default
        let old: Settings = serde_json::from_str(r#"{"gateway_port": 17870}"#).unwrap();
        assert_eq!((old.conversion_working_set_mib, old.conversion_private_mib, old.engine_ready_timeout_secs), (0, 0, 0));
    }

    #[test]
    fn the_cli_defaults_follow_the_saved_library_and_bind() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("settings.json");
        let lib = dir.path().join("my lib");
        let store = SettingsStore::at(f.clone());
        let mut s = Settings::default();
        s.gateway_port = 17999;
        s.active_library = Some(lib.clone());
        store.save(&s).unwrap();
        let v = saved_json(&f).unwrap();
        assert_eq!(library_of(&v), Some(lib));
        assert_eq!(listen_of(Some(&v)).to_string(), "127.0.0.1:17999");
        // no file, or no library picked: nothing invented
        assert_eq!(listen_of(None).to_string(), "127.0.0.1:17870");
        assert_eq!(library_of(&serde_json::json!({})), None);
        assert_eq!(library_of(&serde_json::json!({ "active_library": "  " })), None);
        // A folder the person already chose is kept exactly as saved, including one an older Linux build
        // proposed (`/Plinth`): #289 changes where a new install points, never what anyone already set.
        assert_eq!(library_of(&serde_json::json!({ "active_library": "/Plinth" })), Some(PathBuf::from("/Plinth")));
        // a LAN bind saved for remote access is not taken over; a loopback one is
        let lan = serde_json::json!({ "gateway_port": 18000, "remote": { "enabled": true, "listen": "0.0.0.0" } });
        assert_eq!(listen_of(Some(&lan)).to_string(), "127.0.0.1:18000");
        let lo = serde_json::json!({ "gateway_port": 18001, "remote": { "listen": "::1" } });
        assert_eq!(listen_of(Some(&lo)).to_string(), "[::1]:18001");
    }

    #[test]
    fn the_cli_reads_the_gateway_port_the_app_saved() {        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("settings.json");
        assert_eq!(gateway_port_in(&f), DEFAULT_GATEWAY_PORT, "no file");
        // the file the store writes is the file the CLI reads
        let store = SettingsStore::at(f.clone());
        let mut s = Settings::default();
        s.gateway_port = 17999;
        store.save(&s).unwrap();
        assert_eq!(gateway_port_in(&f), 17999);
        for bad in ["not json", r#"{"gateway_port": 80}"#, r#"{"gateway_port": 70000}"#, r#"{"gateway_port": "x"}"#, "{}"] {
            std::fs::write(&f, bad).unwrap();
            assert_eq!(gateway_port_in(&f), DEFAULT_GATEWAY_PORT, "{bad}");
        }
    }

    #[test]
    fn missing_file_gives_defaults_and_roundtrip_works() {
        let dir = tempfile::tempdir().unwrap();
        let store = SettingsStore::at(dir.path().join("Plinth").join("settings.json"));
        let mut s = store.load().unwrap();
        assert_eq!(s.endpoints, vec!["https://hf-mirror.com", "https://huggingface.co"]);
        assert_eq!(s.gateway_port, 17870);
        assert!(!s.telemetry);
        s.active_library = Some(dir.path().join("lib"));
        s.hf_token = Some("hf_secret".into());
        store.save(&s).unwrap();
        let back = store.load().unwrap();
        assert_eq!(back.active_library, s.active_library);
        assert_eq!(back.library_roots, vec![dir.path().join("lib")]);
        assert_eq!(back.hf_token.as_deref(), Some("hf_secret"));
        assert!(!format!("{back:?}").contains("hf_secret"));
    }

    #[test]
    fn a_failed_load_keeps_fallback_settings_from_overwriting_the_profile() {
        let dir = tempfile::tempdir().unwrap();
        let (store, mem, path) = with_memory_store(&dir);
        let writer = store.clone();
        mem.set(HF_TOKEN, "fixture").unwrap();
        store.confirm_remote().unwrap();
        assert!(store.remote_confirmed());
        let truncated = br#"{"library_roots":["A","B"],"active_library":"B","language":"#;
        std::fs::write(&path, truncated).unwrap();

        // Like desktop startup, keep running on defaults after a read error.
        assert!(matches!(store.load_report(), Err(Error::Json { .. })));
        let result = writer.save(&Settings::default());
        assert_eq!(std::fs::read(&path).unwrap(), truncated);
        assert_eq!(mem.get(HF_TOKEN).unwrap().as_deref(), Some("fixture"));
        assert!(result.is_err());
        assert!(!store.remote_confirmed());
    }

    #[cfg(windows)]
    #[test]
    fn a_failed_load_while_locked_preserves_both_libraries_after_unlock() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let (a, b) = (dir.path().join("A"), dir.path().join("B"));
        let old = serde_json::json!({"schema": 1, "library_roots": [a, b], "active_library": b});
        std::fs::write(&path, old.to_string()).unwrap();
        let store = SettingsStore::at(&path);
        let lock = std::fs::OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();
        assert!(matches!(store.load_report(), Err(Error::Io { .. })));
        drop(lock);
        let result = store.save(&Settings::default());

        let restarted = SettingsStore::at(&path);
        let loaded = restarted.load().unwrap();
        assert_eq!(loaded.library_roots, [a, b.clone()]);
        assert_eq!(loaded.active_library, Some(b));
        assert!(result.is_err());
        restarted.save(&loaded).unwrap();
    }

    /// Issue #125: adding a root is one entry however the folder is spelled, and switching the active root is a settings
    /// change only: no file moves, nothing is deleted, and the old root stays in the list so the person can switch back.
    #[test]
    fn a_library_root_is_added_once_and_switching_the_active_root_keeps_the_old_one() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("A");
        let b = dir.path().join("B");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join("model.bin"), b"bytes").unwrap();
        let f = dir.path().join("settings.json");
        let store = SettingsStore::at(f.clone());
        let mut s = Settings::default();
        assert!(s.add_library_root(&a));
        assert!(!s.add_library_root(&a.join("..").join("A")), "the same folder through its parent is the same root");
        assert!(!s.add_library_root(&PathBuf::from(format!("{}{}", a.display(), std::path::MAIN_SEPARATOR))));
        assert_eq!(s.library_roots, vec![a.clone()]);
        assert!(s.active_library.is_none(), "adding a root does not switch to it");
        // select it, save, then switch: the old root stays known and its bytes are untouched
        s.activate_library(&a);
        store.save(&s).unwrap();
        let mut back = store.load().unwrap();
        assert_eq!(back.active_library, Some(a.clone()));
        assert_eq!(back.library_roots, vec![a.clone()]);
        assert_eq!(back.activate_library(&b), Some(a.clone()));
        store.save(&back).unwrap();
        let back = store.load().unwrap();
        assert_eq!(back.active_library, Some(b.clone()));
        assert_eq!(back.library_roots, vec![a.clone(), b.clone()]);
        assert_eq!(std::fs::read(a.join("model.bin")).unwrap(), b"bytes", "switching the path moved nothing");
        assert_eq!(std::fs::read_dir(&b).unwrap().count(), 0, "and wrote nothing into the new root");
        assert_eq!(back.known_library_root(&a.join(".")), Some(&a), "the old root is found however it is spelled");
    }

    /// Issue #292: a folder picked by mistake can leave the known list, and nothing on the disk is touched by that. The
    /// folder in use stays — it is where the library is now — so the list can never name no library.
    #[test]
    fn a_known_folder_can_be_forgotten_and_the_folder_in_use_cannot() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("A"), dir.path().join("B"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join("model.bin"), b"bytes").unwrap();
        let mut s = Settings::default();
        s.activate_library(&a);
        s.add_library_root(&b);
        s.validate().unwrap();
        assert_eq!(s.library_roots, vec![a.clone(), b.clone()]);

        // The folder in use is refused, however it is spelled.
        assert!(!s.forget_library_root(&a), "the library is here, so it stays listed");
        assert!(!s.forget_library_root(&a.join(".")), "one folder however it is spelled");
        assert_eq!(s.library_roots, vec![a.clone(), b.clone()]);
        assert_eq!(s.active_library, Some(a.clone()), "nothing about the folder in use changed");

        // A folder that is only listed goes out of the list, and its files are untouched.
        assert!(s.forget_library_root(&b));
        assert_eq!(s.library_roots, vec![a.clone()]);
        s.validate().unwrap();
        assert_eq!(s.library_roots, vec![a.clone()], "validate does not bring the forgotten folder back");
        assert!(b.is_dir(), "the folder itself was never removed");
        assert_eq!(std::fs::read(a.join("model.bin")).unwrap(), b"bytes");
        // Forgetting one already forgotten changes nothing, and reports it.
        assert!(!s.forget_library_root(&b));

        // A save and restart keep the shortened list and the folder in use, and the forgotten folder's file stays whole.
        let f = dir.path().join("settings.json");
        let store = SettingsStore::at(f);
        s.activate_library(&b);
        s.forget_library_root(&a);
        store.save(&s).unwrap();
        let back = store.load().unwrap();
        assert_eq!(back.active_library, Some(b.clone()));
        assert_eq!(back.library_roots, vec![b.clone()], "the forgotten folder does not come back on restart");
        assert_eq!(std::fs::read(a.join("model.bin")).unwrap(), b"bytes", "forgetting the old folder deleted nothing");
        assert!(a.is_dir());
    }

    /// Issue #292 review: keeping an automatic folder pins it as the person's explicit choice (so another disk with more
    /// free space cannot move it on restart), and undoing that pick clears the explicit choice again without touching a
    /// file or dropping the known roots.
    #[test]
    fn a_kept_folder_is_pinned_and_returning_to_automatic_clears_the_choice_without_touching_files() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("A");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::write(a.join("model.bin"), b"kept bytes").unwrap();
        let f = dir.path().join("settings.json");
        let store = SettingsStore::at(f);
        let mut s = Settings::default();
        assert!(s.active_library.is_none(), "a fresh profile starts on Plinth's automatic folder");

        // "Keep this folder": the effective automatic folder becomes the stored explicit root.
        s.activate_library(&a);
        assert_eq!(s.active_library, Some(a.clone()));
        assert_eq!(s.library_roots, vec![a.clone()]);
        store.save(&s).unwrap();
        let back = store.load().unwrap();
        assert_eq!(back.active_library, Some(a.clone()), "the kept folder survives a restart");
        assert_eq!(back.library_roots, vec![a.clone()]);
        assert_eq!(std::fs::read(a.join("model.bin")).unwrap(), b"kept bytes");

        // Undo back to Plinth's automatic choice: no explicit root, known list kept, files whole.
        s.use_automatic_library();
        assert_eq!(s.active_library, None);
        assert_eq!(s.library_roots, vec![a.clone()], "returning to automatic does not drop the known folder");
        store.save(&s).unwrap();
        let back = store.load().unwrap();
        assert_eq!(back.active_library, None, "restart follows the PC's automatic choice again");
        assert_eq!(back.library_roots, vec![a.clone()]);
        assert!(a.is_dir());
        assert_eq!(std::fs::read(a.join("model.bin")).unwrap(), b"kept bytes");
        assert!(s.use_automatic_library().is_none(), "already automatic: nothing changes");
    }

    /// Issue #289: a saved root that cannot be opened is kept exactly as it is. Opening it fails and
    /// the screen names the folder; nothing is migrated, cleared or moved. The person chooses a
    /// writable folder instead, and the old one stays in the known roots (so its files stay findable).
    #[test]
    fn a_library_that_cannot_be_opened_is_kept_until_the_person_activates_another() {
        let dir = tempfile::tempdir().unwrap();
        // A root no account can open: it sits under a regular file. The report's `/Plinth` is the
        // Unix instance of the same state (a normal user cannot write the filesystem root).
        let blocker = dir.path().join("a file");
        std::fs::write(&blocker, b"not a folder").unwrap();
        let old = blocker.join("Plinth");
        assert!(crate::Library::open(&old).is_err(), "opening the saved root is refused");
        let f = dir.path().join("settings.json");
        let store = SettingsStore::at(f.clone());
        let mut s = Settings::default();
        s.active_library = Some(old.clone());
        s.add_library_root(&old);
        store.save(&s).unwrap();
        let saved = std::fs::read(&f).unwrap();
        let mut s = store.load().unwrap();
        assert_eq!(s.active_library, Some(old.clone()), "the saved value is not migrated or cleared");
        assert_eq!(s.library_roots, vec![old.clone()], "the refused root is still known");
        // Choosing a writable folder is a settings change: it takes effect now, and the old root is
        // kept in the list rather than deleted or overwritten.
        let new = dir.path().join("new library");
        crate::Library::open(&new).unwrap();
        assert_eq!(s.activate_library(&new), Some(old.clone()), "the refused root is the previous one");
        store.save(&s).unwrap();
        let after = store.load().unwrap();
        assert_eq!(after.active_library, Some(new.clone()));
        assert_eq!(after.library_roots, vec![old.clone(), new], "the old root stays listed");
        assert_ne!(std::fs::read(&f).unwrap(), saved, "the new choice is written to the file");
    }

    /// A library moved to another root (issue #125) still lists the old root, and the settings file keeps both: the move
    /// changes the active root only after the copy was checked.
    #[test]
    fn a_moved_library_leaves_the_old_root_listed() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("A"), dir.path().join("B"));
        std::fs::create_dir_all(a.join("models")).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join("models").join("m.gguf"), b"w").unwrap();
        let mut s = Settings::default();
        s.activate_library(&a);
        let plan = crate::library::plan_move_with(&a, &b, crate::library::MoveOptions { force_copy: true, available_bytes: None }).unwrap();
        crate::library::move_library(&plan, &crate::library::NullMoveSink, &crate::library::CancelToken::default()).unwrap();
        assert!(a.join("models/m.gguf").is_file() && b.join("models/m.gguf").is_file(), "cross-volume move keeps the source copy and writes the target");
        s.activate_library(&b);
        s.validate().unwrap();
        assert_eq!(s.active_library, Some(b.clone()));
        assert_eq!(s.library_roots, vec![a.clone(), b.clone()], "the old root stays listed");
    }

    fn with_memory_store(dir: &tempfile::TempDir) -> (SettingsStore, Arc<crate::secrets::MemorySecrets>, PathBuf) {
        let mem = Arc::new(crate::secrets::MemorySecrets::default());
        let path = dir.path().join("settings.json");
        (SettingsStore::at(&path).with_secrets(mem.clone()), mem, path)
    }

    const PLAIN_FILE: &str = r#"{"language":"en","hf_token":"hf_PLAINtokenVALUE0123456789","remote":{"enabled":true,"access_key":"access-key-plain-0123456789abcdef","management_key":"mgmt-key-plain-0123456789abcdefgh"}}"#;

    #[test]
    fn plain_secrets_move_to_the_store_on_first_load_and_leave_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let (store, mem, path) = with_memory_store(&dir);
        std::fs::write(&path, PLAIN_FILE).unwrap();
        let (s, report) = store.load_report().unwrap();
        assert_eq!(s.hf_token.as_deref(), Some("hf_PLAINtokenVALUE0123456789"));
        assert_eq!(s.remote.access_key.as_deref(), Some("access-key-plain-0123456789abcdef"));
        assert_eq!(report.migrated.len(), 3, "{report:?}");
        assert!(report.failed.is_empty());
        assert_eq!(mem.get(HF_TOKEN).unwrap().as_deref(), Some("hf_PLAINtokenVALUE0123456789"));
        assert_eq!(mem.get(REMOTE_MANAGEMENT_KEY).unwrap().as_deref(), Some("mgmt-key-plain-0123456789abcdefgh"));
        let file = std::fs::read_to_string(&path).unwrap();
        for leak in ["hf_PLAIN", "access-key-plain", "mgmt-key-plain"] {
            assert!(!file.contains(leak), "{leak} is still in settings.json: {file}");
        }
        assert!(file.contains("\"language\": \"en\"") && file.contains("\"enabled\": true"));
        // The second start reads them from the store and has nothing to move.
        let (again, report2) = store.load_report().unwrap();
        assert_eq!(again.hf_token, s.hf_token);
        assert_eq!(again.remote.access_key, s.remote.access_key);
        assert!(report2.migrated.is_empty() && report2.failed.is_empty());
    }

    #[test]
    fn a_secret_that_cannot_be_moved_stays_in_the_file_and_is_not_lost() {
        let dir = tempfile::tempdir().unwrap();
        let (store, mem, path) = with_memory_store(&dir);
        std::fs::write(&path, PLAIN_FILE).unwrap();
        mem.fail_writes.store(true, Ordering::SeqCst);
        let (s, report) = store.load_report().unwrap();
        assert_eq!(s.hf_token.as_deref(), Some("hf_PLAINtokenVALUE0123456789"), "the value is still usable");
        assert!(report.migrated.is_empty() && report.failed.len() == 3, "{report:?}");
        assert!(std::fs::read_to_string(&path).unwrap().contains("hf_PLAINtokenVALUE0123456789"), "nothing was removed from the file");
        // Once the store works, the next start moves them.
        mem.fail_writes.store(false, Ordering::SeqCst);
        let (_, report) = store.load_report().unwrap();
        assert_eq!(report.migrated.len(), 3);
        assert!(!std::fs::read_to_string(&path).unwrap().contains("hf_PLAIN"));
    }

    #[test]
    fn saving_keeps_secrets_out_of_the_file_and_clearing_deletes_them() {
        let dir = tempfile::tempdir().unwrap();
        let (store, mem, path) = with_memory_store(&dir);
        let mut s = Settings::default();
        s.hf_token = Some("hf_SAVEDtoken0123456789".into());
        s.enable_remote(Some("0.0.0.0".parse().unwrap())).unwrap();
        let key = s.remote.access_key.clone().unwrap();
        store.save(&s).unwrap();
        let file = std::fs::read_to_string(&path).unwrap();
        assert!(!file.contains("hf_SAVEDtoken") && !file.contains(&key), "{file}");
        assert!(file.contains("\"listen\": \"0.0.0.0\""));
        assert_eq!(mem.get(REMOTE_ACCESS_KEY).unwrap().as_deref(), Some(key.as_str()));
        let back = store.load().unwrap();
        assert_eq!(back.hf_token.as_deref(), Some("hf_SAVEDtoken0123456789"));
        assert_eq!(back.remote.access_key.as_deref(), Some(key.as_str()));
        // clearing the token removes it from the store
        let mut cleared = back.clone();
        cleared.hf_token = None;
        store.save(&cleared).unwrap();
        assert_eq!(mem.get(HF_TOKEN).unwrap(), None);
        assert_eq!(store.load().unwrap().hf_token, None);
        assert_eq!(mem.get(REMOTE_ACCESS_KEY).unwrap().as_deref(), Some(key.as_str()), "the key stays");
    }

    #[test]
    fn a_custom_access_key_is_checked_without_ever_repeating_it() {
        for good in [
            "abcdefghijklmnop",
            "0123456789abcdef",
            "my-own_key.0123456789",
            "!\"#$%&'()*+,-./0",
        ] {
            assert_eq!(custom_access_key(good).unwrap(), good);
            assert_eq!(custom_access_key(&format!("  {good}  ")).unwrap(), good, "surrounding space is trimmed");
        }
        let long = "k".repeat(MAX_CUSTOM_ACCESS_KEY);
        assert_eq!(custom_access_key(&long).unwrap(), long, "the longest accepted");
        let too_long = "k".repeat(MAX_CUSTOM_ACCESS_KEY + 1);
        for (bad, _why) in [
            ("", "empty"),
            ("     ", "whitespace only"),
            ("short-key", "15 characters"),
            ("abcdefghijklmno", "15 characters"),
            ("abcdefgh ijklmnop", "a space inside"),
            ("abcdefgh\tijklmnop", "a tab inside"),
            ("abcdefghijkl\nmnop", "a line break inside"),
            ("abcdefghijklmnop\u{7f}", "a DEL control character"),
            ("abcdefghijklmnop\u{e9}", "not ASCII"),
            ("abcdefghijklmnop\u{4e2d}", "a CJK character"),
            (too_long.as_str(), "too long"),
        ] {
            let e = custom_access_key(bad).expect_err(bad);
            let why = e.to_string();
            // the sentence names the rule, and never echoes the value that was refused
            assert!(why.contains("remote.access_key"), "{why}");
            let shown = bad.trim();
            if shown.len() >= 4 && !shown.contains('\u{4e2d}') {
                assert!(!why.contains(shown), "the refused value was repeated: {why}");
            }
        }
        // a key equal to the management key is refused, as a load would refuse it
        let mut r = RemoteSettings::default();
        r.management_key = Some("management-key-0123456789".into());
        let e = r.set_access_key("management-key-0123456789").unwrap_err();
        assert!(e.to_string().contains("must differ"), "{e}");
        r.set_access_key("my-access-key-0123456789").unwrap();
        assert_eq!(r.access_key.as_deref(), Some("my-access-key-0123456789"));
    }

    #[test]
    fn a_custom_access_key_survives_a_save_and_a_restart_and_leaves_other_settings_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let store = SettingsStore::at(&path);
        // An auto-generated key of an older version stays valid: loading it changes nothing.
        let mut s = Settings::default();
        s.enable_lan(true, true).unwrap();
        let generated = s.remote.access_key.clone().unwrap();
        store.save(&s).unwrap();
        let loaded = store.load().unwrap();
        assert_eq!(loaded.remote.access_key.as_deref(), Some(generated.as_str()), "the generated key is kept");
        // A custom key replaces it and is kept across a restart; the unrelated settings are the same.
        let mut s = loaded.clone();
        s.remote.set_access_key("custom-lan-key-0123456789").unwrap();
        let language = s.language.clone();
        let port = s.gateway_port;
        let endpoints = s.endpoints.clone();
        store.save(&s).unwrap();
        let again = store.load().unwrap();
        assert_eq!(again.remote.access_key.as_deref(), Some("custom-lan-key-0123456789"));
        assert_ne!(again.remote.access_key.as_deref(), Some(generated.as_str()), "the old key is no longer the setting");
        assert_eq!((again.language, again.gateway_port, again.endpoints), (language, port, endpoints));
        assert!(again.lan.enabled && again.lan.require_key && again.remote.enabled);
        // With a secret store the same key is read back from the store, and nothing secret is left in the file.
        let mem = std::sync::Arc::new(crate::secrets::MemorySecrets::default());
        let store = SettingsStore::at(&path).with_secrets(mem.clone());
        store.save(&s).unwrap();
        let file = std::fs::read_to_string(&path).unwrap();
        assert!(!file.contains("custom-lan-key-0123456789"), "the key is in the store, not the file: {file}");
        assert_eq!(mem.get(REMOTE_ACCESS_KEY).unwrap().as_deref(), Some("custom-lan-key-0123456789"));
        let after_migration = store.load().unwrap();
        assert_eq!(after_migration.remote.access_key.as_deref(), Some("custom-lan-key-0123456789"));
    }

    #[test]
    fn custom_management_key_is_distinct_redacted_and_restored_after_failed_save() {
        let dir = tempfile::tempdir().unwrap();
        let (store, mem, path) = with_memory_store(&dir);
        let mut s = Settings::default();
        let access = s.remote.rotate_access_key().unwrap();
        let old = s.remote.rotate_management_key().unwrap();
        store.save(&s).unwrap();
        for bad in ["", " ", "short", &"a".repeat(19), &"b".repeat(129), "1234567890 1234567890", "1234567890中1234567890", "1234567890\n1234567890", &access] {
            let e = s.remote.set_management_key(bad).unwrap_err();
            assert!(bad.trim().is_empty() || !e.to_string().contains(bad));
            assert!(s.remote.management_key.as_ref() == Some(&old));
        }
        let new = "test-new-admin-12345";
        s.remote.set_management_key(&format!("  {new}  ")).unwrap();
        assert!(!format!("{:?}", s.remote).contains(new));
        assert!(s.remote.set_access_key(new).is_err());
        let tmp = path.with_extension("json.tmp");
        std::fs::create_dir(&tmp).unwrap();
        assert!(store.save(&s).is_err());
        assert!(mem.get(REMOTE_MANAGEMENT_KEY).unwrap() == Some(old));
        std::fs::remove_dir(tmp).unwrap();
        store.save(&s).unwrap();
        assert!(!std::fs::read_to_string(&path).unwrap().contains(new));
        let restarted = SettingsStore::at(path).with_secrets(mem).load().unwrap();
        assert!(restarted.remote.management_key.as_deref() == Some(new));
        assert!(restarted.remote.access_key == Some(access));
        assert!(custom_management_key(&"x".repeat(128)).is_ok());
    }

    #[test]
    fn a_save_that_cannot_reach_the_store_fails_and_leaves_the_file_alone() {
        let dir = tempfile::tempdir().unwrap();
        let (store, mem, path) = with_memory_store(&dir);
        let mut s = Settings::default();
        s.language = "en".into();
        store.save(&s).unwrap();
        let before = std::fs::read_to_string(&path).unwrap();
        s.language = "zh-CN".into();
        s.hf_token = Some("hf_NEWtoken0123456789abc".into());
        mem.fail_writes.store(true, Ordering::SeqCst);
        assert!(store.save(&s).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    }

    #[test]
    fn an_unreadable_store_does_not_cost_the_stored_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let (store, mem, _) = with_memory_store(&dir);
        let mut s = Settings::default();
        s.hf_token = Some("hf_KEEPme0123456789abcd".into());
        store.save(&s).unwrap();
        mem.fail_reads.store(true, Ordering::SeqCst);
        let (loaded, report) = store.load_report().unwrap();
        assert_eq!(loaded.hf_token, None);
        assert!(report.failed.iter().any(|(n, _)| n == HF_TOKEN));
        // The app saves something else; the secret it could not read must survive.
        let mut other = loaded.clone();
        other.language = "en".into();
        store.save(&other).unwrap();
        mem.fail_reads.store(false, Ordering::SeqCst);
        assert_eq!(mem.get(HF_TOKEN).unwrap().as_deref(), Some("hf_KEEPme0123456789abcd"));
    }

    #[test]
    fn the_network_order_and_its_provenance_survive_a_save_and_a_load() {
        // Manual priority (0.1.8): the order a person typed, the ModelScope bases and the GitHub mirrors are one
        // stored choice, together with where it came from. A restart reads them back as they were.
        let dir = tempfile::tempdir().unwrap();
        let store = SettingsStore::at(dir.path().join("s.json"));
        let mut s = Settings::default();
        s.endpoints = vec!["https://huggingface.co".into(), "https://hf-mirror.com".into()];
        s.modelscope_endpoints = vec!["https://modelscope.cn".into()];
        s.github_mirrors = vec!["https://gh-proxy.com".into(), "https://mirror.example".into()];
        s.source_order = SourceOrder::ModelScopeFirst;
        s.network_source = crate::netdiag::NetworkSource::Manual;
        s.validate().unwrap();
        store.save(&s).unwrap();
        let back = store.load().unwrap();
        assert_eq!(back.endpoints, s.endpoints);
        assert_eq!(back.modelscope_endpoints, s.modelscope_endpoints);
        assert_eq!(back.github_mirrors, s.github_mirrors);
        assert_eq!(back.source_order, SourceOrder::ModelScopeFirst);
        assert_eq!(back.network_source, crate::netdiag::NetworkSource::Manual);
        // The stored file names the choice, so a later suggestion can see it was already made.
        let text = std::fs::read_to_string(dir.path().join("s.json")).unwrap();
        assert!(text.contains("\"network_source\": \"manual\""), "{text}");
        // A settings file written before this field existed loads with the default, not an error.
        let old = text.replace(",\n  \"network_source\": \"manual\"", "");
        assert!(!old.contains("network_source"), "{old}");
        std::fs::write(dir.path().join("old.json"), old).unwrap();
        let old_store = SettingsStore::at(dir.path().join("old.json"));
        assert_eq!(old_store.load().unwrap().network_source, crate::netdiag::NetworkSource::Default);
    }

    #[test]
    fn validation_normalises_endpoints_and_rejects_nonsense() {
        let mut s = Settings::default();
        s.endpoints = vec!["https://hf-mirror.com/".into(), "https://hf-mirror.com".into(), " http://x:1 ".into()];
        s.telemetry = true;
        s.validate().unwrap();
        assert_eq!(s.endpoints, vec!["https://hf-mirror.com", "http://x:1"]);
        assert!(!s.telemetry);
        s.github_mirrors = vec!["https://m1.example/".into(), "https://m1.example".into(), "http://m2.example".into()];
        s.validate().unwrap();
        assert_eq!(s.github_mirrors, vec!["https://m1.example", "http://m2.example"]);
        s.github_mirrors = vec!["gh.example".into()];
        assert!(s.validate().is_err());
        s.github_mirrors = vec![];
        s.validate().unwrap();
        assert!(s.github_mirrors.is_empty());
        s.endpoints = vec!["ftp://x".into()];
        assert!(s.validate().is_err());
        let mut z = Settings::default();
        z.gateway_port = 0;
        assert!(z.validate().is_err());
    }

    #[test]
    fn remote_defaults_are_closed_and_keys_are_generated_once() {
        let mut s = Settings::default();
        assert!(!s.remote.enabled && s.remote.access_key.is_none() && !s.remote.loopback_exempt && !s.remote.management_remote);
        assert_eq!(s.remote.listen, "127.0.0.1");
        assert!(s.enable_remote(Some("0.0.0.0".parse().unwrap())).unwrap());
        let key = s.remote.access_key.clone().unwrap();
        assert_eq!(key.len(), 43, "32 bytes in base64url without padding");
        assert!(key.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
        assert!(!s.enable_remote(None).unwrap(), "the second enable keeps the key");
        assert_eq!(s.remote.access_key.as_deref(), Some(key.as_str()));
        assert!(!format!("{s:?}").contains(&key), "Debug must not print the key");
        s.remote.management_remote = true;
        s.remote.ensure_keys().unwrap();
        let mk = s.remote.management_key.clone().unwrap();
        assert_ne!(mk, key);
        let dir = tempfile::tempdir().unwrap();
        let store = SettingsStore::at(dir.path().join("s.json"));
        store.save(&s).unwrap();
        assert_eq!(store.load().unwrap().remote, s.remote);
        // 0.1.7: LAN mode always binds 0.0.0.0, so the old `listen` text is not read any more
        s.remote.listen = "not-an-ip".into();
        assert!(s.validate().is_ok());
        assert_eq!(s.remote.listen, "0.0.0.0");
        s.remote.management_key = s.remote.access_key.clone();
        assert!(s.validate().is_err(), "the two keys must differ");
    }

    #[test]
    fn remote_on_is_confirmed_only_after_a_good_save_and_every_save_withdraws_it_first() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.json");
        let store = SettingsStore::at(&path);
        let mut s = Settings::default();
        store.save(&s).unwrap();
        assert!(!store.remote_confirmed(), "off needs no confirmation");
        s.enable_remote(Some("0.0.0.0".parse().unwrap())).unwrap();
        store.save(&s).unwrap();
        assert!(store.remote_confirmed());
        // a save that fails leaves nothing confirmed (the temporary file name is taken by a folder)
        std::fs::create_dir(path.with_extension("json.tmp")).unwrap();
        assert!(store.save(&s).is_err());
        assert!(!store.remote_confirmed(), "the failed save withdrew it");
        std::fs::remove_dir(path.with_extension("json.tmp")).unwrap();
        store.save(&s).unwrap();
        assert!(store.remote_confirmed());
        // turning it off withdraws it
        s.remote.enabled = false;
        store.save(&s).unwrap();
        assert!(!store.remote_confirmed());
        // a record that is not the confirmation text is no confirmation
        s.enable_remote(None).unwrap();
        store.save(&s).unwrap();
        std::fs::write(path.with_extension("json.remote-confirmed"), b"something else").unwrap();
        assert!(!store.remote_confirmed());
    }

    #[test]
    fn a_withdrawal_that_cannot_be_written_stops_the_save() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.json");
        let store = SettingsStore::at(&path);
        let mut on = Settings::default();
        on.enable_remote(Some("0.0.0.0".parse().unwrap())).unwrap();
        store.save(&on).unwrap();
        // a folder with content stands where the record is: it can be neither removed nor overwritten
        let record = path.with_extension("json.remote-confirmed");
        std::fs::remove_file(&record).unwrap();
        std::fs::create_dir(&record).unwrap();
        std::fs::write(record.join("x"), b"x").unwrap();
        let mut off = on.clone();
        off.remote.enabled = false;
        assert!(store.save(&off).is_err());
        assert!(store.load().unwrap().remote.enabled, "the file was not touched");
        assert!(!store.remote_confirmed());
    }

    fn store_with_secrets(path: &Path) -> (SettingsStore, Arc<crate::secrets::MemorySecrets>) {
        let secrets = Arc::new(crate::secrets::MemorySecrets::default());
        (SettingsStore::at(path).with_secrets(secrets.clone()), secrets)
    }

    fn remote_on() -> Settings {
        let mut s = Settings::default();
        s.enable_remote(Some("0.0.0.0".parse().unwrap())).unwrap();
        s
    }

    /// Holds the file open for reading only and allows others nothing but reading: on Windows it can then be neither
    /// removed nor overwritten while it stays perfectly readable. Dropping the handle frees it.
    #[cfg(windows)]
    fn pin(p: &Path) -> std::fs::File {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new().read(true).share_mode(1).open(p).unwrap()
    }

    #[cfg(windows)]
    #[test]
    fn the_revoke_counter_outdates_a_record_that_can_be_neither_removed_nor_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.json");
        let record = path.with_extension("json.remote-confirmed");
        let (store, secrets) = store_with_secrets(&path);
        let on = remote_on();
        store.save(&on).unwrap();
        assert!(store.remote_confirmed(), "a good save of the on state is confirmed");
        // a valid confirmation that cannot be removed or overwritten (held open by another program)
        let held = pin(&record);
        assert!(std::fs::remove_file(&record).is_err() && std::fs::write(&record, b"x").is_err(), "the record is stuck");
        // the user turns remote off, and the save that writes it fails (the temporary file name is taken by a folder), so the file keeps saying "on"
        std::fs::create_dir(path.with_extension("json.tmp")).unwrap();
        let mut off = on.clone();
        off.remote.enabled = false;
        assert!(store.save(&off).is_err());
        // the withdrawal went to the revoke counter, and a restart finds the old on state with an outdated record
        assert!(secrets.get(REMOTE_REVOKE).unwrap().is_some(), "the revoke entry was written");
        assert!(store.load().unwrap().remote.enabled, "the file still says on");
        assert!(std::fs::read(&record).unwrap().starts_with(CONFIRMED), "the old record is still there and is valid text");
        assert!(!store.remote_confirmed(), "but it is older than the revoke entry, so the start is closed");
        // once the program lets go, a good save of the on state writes a newer record
        drop(held);
        std::fs::remove_dir(path.with_extension("json.tmp")).unwrap();
        store.save(&on).unwrap();
        assert!(store.remote_confirmed(), "a confirmation newer than the last revoke counts");
        store.save(&off).unwrap();
        assert!(!store.remote_confirmed());
    }

    #[cfg(windows)]
    #[test]
    fn with_no_withdrawal_possible_anywhere_the_save_fails_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.json");
        let record = path.with_extension("json.remote-confirmed");
        let (store, secrets) = store_with_secrets(&path);
        let on = remote_on();
        store.save(&on).unwrap();
        // neither the record nor the credential store can take the withdrawal
        let held = pin(&record);
        secrets.fail_writes.store(true, Ordering::SeqCst);
        let mut off = on.clone();
        off.remote.enabled = false;
        let err = store.save(&off).unwrap_err();
        assert!(matches!(err, Error::RemoteRevokeUnwritten(_)), "{err:?}");
        assert!(store.load().unwrap().remote.enabled, "the settings file was not touched");
        drop(held);
    }

    #[test]
    fn a_record_counts_only_when_the_counter_store_can_be_read_and_the_counter_is_older() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.json");
        let (store, secrets) = store_with_secrets(&path);
        store.save(&remote_on()).unwrap();
        assert!(store.remote_confirmed());
        // the store cannot be read: nothing can be compared, so nothing is confirmed
        secrets.fail_reads.store(true, Ordering::SeqCst);
        assert!(!store.remote_confirmed());
        secrets.fail_reads.store(false, Ordering::SeqCst);
        assert!(store.remote_confirmed());
        // a counter that is not a number outdates everything
        secrets.set(REMOTE_REVOKE, "garbage").unwrap();
        assert!(!store.remote_confirmed());
        // the record of a version without a counter does not count against a store, and does without one
        secrets.set(REMOTE_REVOKE, "0").unwrap();
        std::fs::write(path.with_extension("json.remote-confirmed"), CONFIRMED).unwrap();
        assert!(!store.remote_confirmed());
        assert!(SettingsStore::at(&path).remote_confirmed());
        // a record that cannot be confirmed (store unreadable at confirm time) is not written
        std::fs::remove_file(path.with_extension("json.remote-confirmed")).unwrap();
        secrets.fail_reads.store(true, Ordering::SeqCst);
        assert!(store.confirm_remote().is_err());
        assert!(!path.with_extension("json.remote-confirmed").exists());
    }

    #[test]
    fn base64url_matches_known_vectors() {
        assert_eq!(base64url(b""), "");
        assert_eq!(base64url(b"f"), "Zg");
        assert_eq!(base64url(b"fo"), "Zm8");
        assert_eq!(base64url(b"foo"), "Zm9v");
        assert_eq!(base64url(&[0xfb, 0xff, 0xfe]), "-__-");
    }

    #[test]
    fn unknown_and_missing_fields_are_tolerated() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("s.json");
        std::fs::write(&p, r#"{"language":"en","future_field":1}"#).unwrap();
        let s = SettingsStore::at(&p).load().unwrap();
        assert_eq!(s.language, "en");
        assert_eq!(s.gateway_port, 17870);
    }
    /// The engine folders are one setting in the app's own file: adding one keeps every other setting, adding the same
    /// folder twice (however it is spelled) changes nothing, and removing one touches no file in it.
    #[test]
    fn engine_folders_are_added_once_and_removed_by_any_spelling() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let a = dir.path().join("engines");
        let b = dir.path().join("more");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("desktop-ui.json"), r#"{"theme":"dark","engine_scan":[]}"#).unwrap();

        let (list, added) = add_engine_scan_dir(&data, &a).unwrap();
        assert!(added);
        assert_eq!(list, vec![a.clone()]);
        // the same folder, spelled with a trailing separator: not added again. On Windows the different case is
        // also the same folder (the filesystem is case-insensitive) and canonicalize resolves it; on Unix the
        // upper-case spelling names a different (missing) folder, so only the trailing separator is collapsed.
        #[cfg(windows)]
        let spelled = PathBuf::from(format!("{}\\", a.display().to_string().to_uppercase()));
        #[cfg(not(windows))]
        let spelled = PathBuf::from(format!("{}/", a.display()));
        let (list, added) = add_engine_scan_dir(&data, &spelled).unwrap();
        assert!(!added, "the same folder that is already listed is not added twice");
        assert_eq!(list.len(), 1);

        let (list, _) = add_engine_scan_dir(&data, &b).unwrap();
        assert_eq!(list, vec![a.clone(), b.clone()]);
        // removing with a path that walks through its parent still names the same folder
        let (list, removed) = remove_engine_scan_dir(&data, &a.join("..").join(a.file_name().unwrap())).unwrap();
        assert!(removed);
        assert_eq!(list, vec![b.clone()]);
        let (list, removed) = remove_engine_scan_dir(&data, &a).unwrap();
        assert!(!removed, "a folder that is not listed is not reported as removed");
        assert_eq!(list, vec![b.clone()]);

        // every other setting survives the writes
        let text = std::fs::read_to_string(data.join("desktop-ui.json")).unwrap();
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["theme"], "dark");
        assert_eq!(v["engine_scan"], serde_json::json!([b.display().to_string()]));
        assert!(b.is_dir(), "removing a folder from the list does not touch the folder");
        std::fs::write(data.join("desktop-ui.json"), "invalid JSON").unwrap();
        assert!(add_engine_scan_dir(&data, &a).is_err());
        assert_eq!(std::fs::read_to_string(data.join("desktop-ui.json")).unwrap(), "invalid JSON");
    }

    /// The Rust description used by the CLI and settings must agree with the desktop's `describeService` on the
    /// shared cases, including every rejected form and without echoing an input into the error.
    #[test]
    fn external_service_description_matches_the_desktop_shared_cases() {
        let cases: Vec<serde_json::Value> =
            serde_json::from_str(include_str!("../../plinth-desktop/tools/service-url-cases.json")).unwrap();
        for case in cases {
            let protocol = case["protocol"].as_str().unwrap();
            let base = case["baseUrl"].as_str().unwrap();
            let expected = &case["expected"];
            match describe_service(protocol, base) {
                Ok(desc) => {
                    assert!(!expected.is_null(), "{protocol} {base:?} unexpectedly valid: {desc:?}");
                    assert_eq!(serde_json::to_value(&desc).unwrap(), *expected, "{protocol} {base:?}");
                }
                Err(msg) => {
                    assert!(expected.is_null(), "{protocol} {base:?} unexpectedly invalid: {msg}");
                    assert!(base.is_empty() || !msg.contains(base), "the error does not echo input: {msg}");
                }
            }
        }
    }

    /// External service registrations are metadata in settings.json: canonical, idempotent, inspectable, and
    /// separate from local instances. Nothing contacts, probes or collects a key, and older files still load.
    #[test]
    fn external_service_registrations_are_canonical_metadata_only() {
        let mut s = Settings::default();
        assert!(s.external_services.is_empty());
        let (desc, added) = s.add_external_service("openai", "http://127.0.0.1:9080/").unwrap();
        assert!(added);
        assert_eq!(desc.base_url, "http://127.0.0.1:9080/v1");
        assert_eq!(desc.models_url, "http://127.0.0.1:9080/v1/models");
        let (same, added) = s.add_external_service("openai", "http://127.0.0.1:9080/v1").unwrap();
        assert!(!added, "the same canonical protocol and address is idempotent");
        assert_eq!(same, desc);
        assert_eq!(s.external_services.len(), 1);
        let (_, added) = s.add_external_service("ollama", "http://127.0.0.1:9080").unwrap();
        assert!(added, "the same origin may expose both protocols separately");
        assert_eq!(s.external_services.len(), 2);
        assert_eq!(s.remove_external_service("openai", "http://127.0.0.1:9080/v1").unwrap(), Some(desc));
        assert_eq!(s.remove_external_service("openai", "http://127.0.0.1:9080/v1").unwrap(), None);
        assert_eq!(s.external_services.len(), 1);
        for (protocol, base) in [
            ("auto", "http://127.0.0.1:9080"),
            ("openai", "https://api.example.invalid/?key=fake"),
            ("openai", "https://user:pass@api.example.invalid/v1"),
            ("ollama", "https://api.example.invalid/a/../v1"),
        ] {
            assert!(s.add_external_service(protocol, base).is_err(), "{protocol} {base:?}");
        }
        assert_eq!(s.external_services.len(), 1, "refused adds change nothing");

        // Multiple trailing slashes normalize once, stay stable, keep middle path segments and cannot register twice.
        let mut stable = Settings::default();
        let raw = "https://api.example.invalid//tenant//v1///";
        let (desc, added) = stable.add_external_service("openai", raw).unwrap();
        assert!(added);
        assert_eq!(desc.base_url, "https://api.example.invalid//tenant//v1");
        assert_eq!(desc.models_url, "https://api.example.invalid//tenant//v1/models");
        for spelling in [raw, "https://api.example.invalid//tenant//v1/", "https://api.example.invalid//tenant//v1//"] {
            let (again, added) = stable.add_external_service("openai", spelling).unwrap();
            assert!(!added, "{spelling} is the same registration");
            assert_eq!(again, desc, "{spelling} does not drift");
            assert_eq!(describe_service(&again.protocol, &again.base_url).unwrap(), desc, "the canonical form is a fixed point");
        }
        assert_eq!(stable.external_services.len(), 1);
        let (origin, added) = stable.add_external_service("ollama", "https://api.example.invalid///").unwrap();
        assert!(added);
        assert_eq!(origin.base_url, "https://api.example.invalid/api");
        assert_eq!(stable.external_service_descriptions(), vec![desc, origin]);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(
            &path,
            r#"{"schema":1,"language":"en","gateway_port":17999,"external_services":[{"protocol":"openai","baseUrl":"https://api.example.invalid/tenant/v1///"},{"protocol":"openai","baseUrl":"https://api.example.invalid/tenant/v1/"}]}"#,
        )
        .unwrap();
        let store = SettingsStore::at(&path);
        let loaded = store.load().unwrap();
        assert_eq!(loaded.language, "en");
        assert_eq!(loaded.gateway_port, 17999);
        assert_eq!(
            loaded.external_services,
            vec![ExternalService { protocol: "openai".into(), base_url: "https://api.example.invalid/tenant/v1".into() }]
        );
        let mut updated = loaded;
        updated.add_external_service("ollama", "https://api.example.invalid///").unwrap();
        let listed = updated.external_service_descriptions();
        store.save(&updated).unwrap();
        let reloaded = SettingsStore::at(&path).load().unwrap();
        assert_eq!(reloaded.external_services, updated.external_services, "save/reload keeps the canonical registrations");
        assert_eq!(reloaded.external_service_descriptions(), listed, "list output is consistent after reload");
        let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["language"], "en");
        assert_eq!(saved["gateway_port"], 17999);
        assert_eq!(saved["external_services"], serde_json::json!([
            { "protocol": "openai", "baseUrl": "https://api.example.invalid/tenant/v1" },
            { "protocol": "ollama", "baseUrl": "https://api.example.invalid/api" }
        ]));
        assert!(!dir.path().join("instances").exists(), "registration touches no local instance");

        // An older file has no field; a key-like extra field is refused and its value never appears in the error.
        std::fs::write(&path, r#"{"language":"zh-CN"}"#).unwrap();
        assert!(SettingsStore::at(&path).load().unwrap().external_services.is_empty());
        std::fs::write(
            &path,
            r#"{"external_services":[{"protocol":"openai","baseUrl":"https://api.example.invalid/v1","apiKey":"synthetic-key-534"}]}"#,
        )
        .unwrap();
        let err = SettingsStore::at(&path).load().unwrap_err().to_string();
        assert!(!err.contains("synthetic-key-534"), "a key-like field's value is not echoed: {err}");
    }

}

#[cfg(test)]
mod concurrent_save;
