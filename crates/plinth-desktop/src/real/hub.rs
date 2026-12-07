//! The llama.cpp hub features (release plan item 10): saved launch profiles, auto-load, the speed test, vision, the resource
//! check. The engine crate answers them on the management API of the gateway (`/plinth/v1`); the app calls it over the
//! loopback address like any other client, so what the UI shows is what an API client gets.
//!
//! `hub_call` is a narrow door: it only forwards the routes below. Loading, switching and stopping a model are not on the
//! list (they go through `instance_start` and `instance_stop`, which keep the instance the UI shows in step).

use super::state::App;
use plinth_core::msg::Code;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use tauri::State;

type A<'a> = State<'a, Arc<App>>;
type R<T> = Result<T, String>;

/// Routes the UI may call, with the methods each allows.
const ROUTES: &[(&str, &[&str])] = &[
    ("/models", &["GET"]),
    ("/models/settings", &["GET", "POST"]),
    ("/models/profiles", &["POST"]),
    ("/models/profiles/delete", &["POST"]),
    ("/models/projectors", &["GET"]),
    ("/models/fit", &["POST"]),
    ("/autoload", &["GET", "POST"]),
    ("/running", &["GET"]),
    ("/bench", &["GET", "POST"]),
    ("/bench/cancel", &["POST"]),
    ("/bench/results", &["GET"]),
];

#[derive(Deserialize)]
pub struct HubReq {
    method: String,
    path: String,
    /// Already URL-encoded, without the question mark.
    #[serde(default)]
    query: String,
    #[serde(default)]
    body: Option<Value>,
}

pub fn route_allowed(method: &str, path: &str) -> bool {
    ROUTES.iter().any(|(p, ms)| *p == path && ms.contains(&method))
}

/// The key the management API wants from this PC while remote access is on: the management key when there is one,
/// otherwise the access key. Nothing is needed while remote access is off.
fn local_key(s: &plinth_runtime::Settings) -> Option<String> {
    if !s.remote.enabled || s.remote.loopback_exempt {
        return None;
    }
    s.remote.management_key.clone().or_else(|| s.remote.access_key.clone())
}

/// The Windows user's own token for state-changing management calls, shared by this app and the command line through Windows
/// Credential Manager (created on the first start). Loaded once per run. `None` when Credential Manager cannot give one: the
/// gateway then keeps every state-changing management route closed (503). The value is added to the diagnostics redaction
/// list the moment it is known, and is never logged or shown.
pub fn local_token() -> Option<plinth_runtime::local_token::LocalToken> {
    static TOKEN: std::sync::OnceLock<Option<plinth_runtime::local_token::LocalToken>> = std::sync::OnceLock::new();
    TOKEN
        .get_or_init(|| {
            // unit tests never touch the real Credential Manager
            #[cfg(test)]
            let t = plinth_runtime::local_token::LocalToken::generate().map_err(|e| e.to_string());
            #[cfg(not(test))]
            let t = plinth_runtime::local_token::load_or_create_for_user().map_err(|e| e.to_string());
            match t {
                Ok(t) => {
                    super::diag::track_secret(t.expose());
                    Some(t)
                }
                Err(e) => {
                    eprintln!("local management token: {e}");
                    None
                }
            }
        })
        .clone()
}

/// `{ status, body }` of the management route. A refusal (4xx, 5xx) is an answer, not an error: the UI turns its
/// `error.code` into a sentence. `Err` is only for "the gateway did not answer at all".
#[tauri::command]
pub async fn hub_call(app: A<'_>, req: HubReq) -> R<Value> {
    let method = req.method.to_ascii_uppercase();
    if !route_allowed(&method, &req.path) {
        return Err(super::errors::err(Code::HubRouteNotAllowed, &[]));
    }
    let app = app.inner();
    let addr = app.gateway_addr.lock().unwrap().clone();
    if addr.is_empty() || app.gateway_error.lock().unwrap().is_some() {
        return Err(super::errors::err(Code::GatewayNotOpen, &[]));
    }
    // The path and query as the gateway will read them: they are signed (a POST) as they go on the wire, see `local_peer::wire_target`.
    let target = format!("/plinth/v1{}{}", req.path, if req.query.is_empty() { String::new() } else { format!("?{}", req.query) });
    let origin = format!("http://{addr}");
    let key = local_key(&app.settings());
    let sent = if method == "POST" {
        // POST changes something: the gateway has to prove that it knows the local token first, then the request carries a
        // proof of its own (the token is never sent). Without a token the gateway keeps these routes closed.
        let Some(token) = local_token() else {
            return Err(super::errors::err(Code::LocalTokenRequired, &[]));
        };
        let body = req.body.unwrap_or_else(|| json!({}));
        plinth_runtime::local_peer::send_signed(&app.http, &origin, &token, reqwest::Method::POST, &target, Some(&body), |rq| {
            let rq = rq.timeout(Duration::from_secs(40));
            match &key {
                Some(k) => rq.bearer_auth(k),
                None => rq,
            }
        })
        .await
    } else {
        // A read without a key is a plain request. A read that carries the key is sent only after the gateway proved that it
        // knows the local token: the key is a secret too, and another program may have taken the port.
        plinth_runtime::local_peer::send_read(&app.http, &origin, local_token().as_ref(), &target, key.as_deref(), Some(Duration::from_secs(40))).await
    };
    let resp = match sent {
        Ok(r) => r,
        // the gateway refused the challenge itself (a key is needed, too many attempts): an answer, like any refusal
        Err(plinth_runtime::local_peer::PeerError::Refused { status, body }) => return Ok(json!({ "status": status, "body": body })),
        Err(plinth_runtime::local_peer::PeerError::Unverified(_)) => return Err(super::errors::err(Code::LocalPeerUnverified, &[])),
        Err(plinth_runtime::local_peer::PeerError::Local(_)) => return Err(super::errors::err(Code::LocalTokenRequired, &[])),
        Err(e) => return Err(super::errors::err(Code::GatewayUnreachable, &[("detail", json!(e.to_string()))])),
    };
    let status = resp.status().as_u16();
    let text = resp.text().await.map_err(|e| super::errors::err(Code::GatewayReadFailed, &[("detail", json!(e.to_string()))]))?;
    let body: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({ "raw": text }));
    Ok(json!({ "status": status, "body": body }))
}

/// `(repo, file, model id)` of a model file below `<root>/models`: `owner/repo/revision/<file>`.
pub fn split_model_path(root: &std::path::Path, path: &std::path::Path) -> Option<(String, String, String)> {
    let rel = path.strip_prefix(root.join("models")).ok()?;
    let parts: Vec<String> = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    if parts.len() < 4 {
        return None;
    }
    let repo = format!("{}/{}", parts[0], parts[1]);
    let file = parts[3..].join("/");
    Some((repo, file, parts.join("/")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn only_the_listed_routes_pass() {
        assert!(route_allowed("GET", "/models"));
        assert!(route_allowed("POST", "/bench"));
        assert!(route_allowed("POST", "/models/fit"));
        assert!(!route_allowed("POST", "/models"), "listing is read only");
        assert!(!route_allowed("POST", "/stop"));
        assert!(!route_allowed("POST", "/models/load"), "loading goes through instance_start");
        assert!(!route_allowed("GET", "/metrics/live/../stop"));
    }

    #[test]
    fn a_model_path_gives_repo_file_and_id() {
        let root = Path::new(r"D:\lib");
        let p = root.join("models").join("Qwen").join("Qwen3-0.6B-GGUF").join("main").join("Qwen3-0.6B-Q8_0.gguf");
        let (repo, file, id) = split_model_path(root, &p).unwrap();
        assert_eq!((repo.as_str(), file.as_str(), id.as_str()), ("Qwen/Qwen3-0.6B-GGUF", "Qwen3-0.6B-Q8_0.gguf", "Qwen/Qwen3-0.6B-GGUF/main/Qwen3-0.6B-Q8_0.gguf"));
        assert!(split_model_path(root, Path::new(r"D:\elsewhere\m.gguf")).is_none());
    }

    #[test]
    fn this_pc_needs_a_key_only_while_remote_access_is_on() {
        let mut s = plinth_runtime::Settings::default();
        assert_eq!(local_key(&s), None);
        s.enable_remote(None).unwrap();
        assert!(local_key(&s).is_some());
        s.remote.loopback_exempt = true;
        assert_eq!(local_key(&s), None);
    }

    #[test]
    fn the_app_has_one_token_per_run_and_the_gateway_it_starts_knows_it() {
        let t = local_token().expect("a token in tests");
        assert_eq!(local_token().as_ref(), Some(&t), "one token for the whole run");
        let cfg = super::super::remote::gateway_config(&plinth_runtime::Settings::default()).unwrap();
        assert_eq!(cfg.local_token.as_ref(), Some(&t), "the gateway the app starts knows it");
        // the token is not in the Debug text of the config
        assert!(!format!("{cfg:?}").contains(t.expose()));
    }
}
