//! A tab-only capability. Never accept cookies or forward browser credentials to the engine.
use super::*;

pub(super) fn asset(path: &str) -> Option<(&'static str, &'static str)> {
    Some(match path {
        "/chat" | "/chat/" => ("text/html; charset=utf-8", include_str!("chat/index.html")),
        "/chat/chat.css" => ("text/css", include_str!("chat/chat.css")),
        "/chat/chat.js" => ("text/javascript", include_str!("chat/chat.js")),
        "/chat/context.js" => (
            "text/javascript",
            include_str!("../../../plinth-desktop/ui/js/chat-context.js"),
        ),
        _ => return None,
    })
}

async fn current(st: &GwState) -> Option<(String, u16, String)> {
    let registry = st.registry.read().unwrap().clone();
    if let Some(reg) = registry {
        let i = reg
            .list()
            .await
            .into_iter()
            .filter(|i| i.view.is_published())
            .min_by_key(|i| !i.definition.alias.eq_ignore_ascii_case(DEFAULT_ALIAS))?;
        use sha2::{Digest, Sha256};
        let run = format!("{:?}-{:?}", i.view.pid, i.view.started_at);
        return Some((
            i.definition.alias,
            i.view.port?,
            hex::encode(Sha256::digest(run)),
        ));
    }
    st.backend.read().unwrap().as_ref().map(|b| {
        (
            b.alias.clone(),
            b.port,
            st.chat_generation.load(Ordering::SeqCst).to_string(),
        )
    })
}

async fn slot_context(st: &GwState, port: u16) -> Option<u32> {
    let mut response = st
        .http
        .get(format!("http://127.0.0.1:{port}/slots"))
        .timeout(Duration::from_secs(2))
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if bytes.len() + chunk.len() > 2 * 1024 * 1024 {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    crate::metrics::probe::parse_slots(std::str::from_utf8(&bytes).ok()?)?
        .ctx_max
        .filter(|n| *n > 0)
}

// Chat sessions are issued exclusively against the access key. Management policy
// changes must not invalidate a chat session or interrupt a chat upload.
pub(super) fn access_changed(old: &SecurityConfig, new: &SecurityConfig) -> bool {
    old.access_key != new.access_key
        || old.remote != new.remote
        || old.lan_require_key != new.lan_require_key
}

fn authorize(
    st: &GwState,
    sec: &Arc<SecurityConfig>,
    ip: IpAddr,
    token: &str,
    key: Option<&str>,
) -> std::result::Result<Option<String>, u16> {
    // Hold the policy read lock across both check and issuance, paired with replace_security.
    let policy = st.security.read().unwrap();
    if access_changed(&policy, sec)
        || (ip.to_canonical().is_loopback() && policy.loopback_exempt != sec.loopback_exempt)
        || policy.max_body_bytes < sec.max_body_bytes
    {
        return Err(401);
    }
    if !sec.remote
        || !sec.lan_require_key
        || (ip.to_canonical().is_loopback() && sec.loopback_exempt)
    {
        return Ok(None);
    }
    let now = Instant::now();
    if st
        .chat_sessions
        .check(Some(token), now)
        .is_some_and(|s| s.remote == ip)
    {
        return Ok(None);
    }
    let Some(key) = key else { return Err(401) };
    if st.chat_login.blocked(ip, now).is_some() {
        return Err(429);
    }
    if !sec
        .access_key
        .as_deref()
        .is_some_and(|k| security::keys_equal(k, key))
    {
        st.chat_login.record_failure(ip, now);
        return Err(401);
    }
    st.chat_login.clear(ip);
    st.chat_sessions
        .create(ip, now)
        .map(|(id, _)| Some(id))
        .ok_or(503)
}

pub(super) async fn handle(
    st: &Arc<GwState>,
    mut g: LogGuard,
    req: Request<Body>,
    ip: IpAddr,
    host: &str,
    sec: Arc<SecurityConfig>,
) -> Response {
    let (parts, body) = req.into_parts();
    let path = parts.uri.path();
    if parts.method == Method::GET {
        if let Some((mime, content)) = asset(path) {
            g.entry.status = 200;
            g.done = true;
            return Response::builder().header(header::CONTENT_TYPE, mime)
                .header("content-security-policy", "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'")
                .header("referrer-policy", "no-referrer").header("x-content-type-options", "nosniff")
                .header(header::CACHE_CONTROL, "no-store").body(Body::from(content)).unwrap();
        }
    }
    let session = path == "/chat/session";
    let headers = &parts.headers;
    if parts.method != Method::POST
        || (!session && path != "/v1/chat/completions")
        || parts.uri.query().is_some()
        || !headers
            .get(header::ORIGIN)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|o| same_origin(o, host))
    {
        return json_response(403, json!({}), &mut g);
    }
    let token = headers
        .get("x-plinth-chat")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    // Reject untrusted inference before polling the body. Recheck after reading in
    // case the key rotated or the session expired during a slow upload.
    if !session {
        if let Err(status) = authorize(st, &sec, ip, token, None) {
            return json_response(status, json!({}), &mut g);
        }
    }
    let limit = sec.max_body_bytes;
    let Ok(bytes) = axum::body::to_bytes(body, if session { 4096 } else { limit }).await else {
        return json_response(413, json!({}), &mut g);
    };
    let Ok(v) = serde_json::from_slice::<Value>(&bytes) else {
        return json_response(400, json!({}), &mut g);
    };
    let issued = match authorize(
        st,
        &sec,
        ip,
        token,
        if session { v["key"].as_str() } else { None },
    ) {
        Ok(id) => id,
        Err(status) => return json_response(status, json!({}), &mut g),
    };
    g.entry.auth = Some("chat_session");
    let target = current(st).await;
    if session {
        let model = if let Some((alias, port, generation)) = target {
            let registry = st.registry.read().unwrap().clone();
            let context = if let Some(reg) = registry {
                // CLI multi-instance gateways have no desktop admin or global model sampler.
                match slot_context(st, port).await {
                    Some(n) => Some(n),
                    None => reg.launch_context(&alias, port).await,
                }
            } else {
                let launch = st
                    .admin
                    .read()
                    .unwrap()
                    .as_ref()
                    .and_then(|a| a.chat_context(&alias));
                st.metrics
                    .read()
                    .unwrap()
                    .as_ref()
                    .map(|m| m.model_status())
                    .filter(|s| s.alias.as_deref() == Some(&alias))
                    .and_then(|s| s.ctx_max)
                    .filter(|n| *n > 0)
                    .or(launch)
            };
            let name = if alias == DEFAULT_ALIAS {
                // the engine's own id for the model it runs, matched by identity: the first row of its list is not
                // necessarily this target's (issue #282), and an engine that does not echo the alias answers nothing
                probe_engine_facts(st, port, &[alias.as_str()]).await.0
            } else {
                None
            };
            json!({"id": alias, "name": name.unwrap_or(alias), "context": context, "generation": generation})
        } else {
            Value::Null
        };
        let mut r = json_response(200, json!({"session":issued,"model":model}), &mut g);
        r.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        return r;
    }
    let Some((alias, _, generation)) = target else {
        return no_model_running(&mut g);
    };
    if v["model"] != alias || v["generation"] != generation {
        return no_model_running(&mut g);
    }
    let Some(messages) = v["messages"].as_array() else {
        return json_response(400, json!({}), &mut g);
    };
    if messages.is_empty()
        || messages.iter().any(|m| {
            !matches!(m["role"].as_str(), Some("system" | "user" | "assistant"))
                || !m["content"].is_string()
                || m.as_object().is_none_or(|o| o.len() != 2)
        })
    {
        return json_response(400, json!({}), &mut g);
    }
    let mut request = json!({"model":alias, "messages":messages, "stream":true, "stream_options":{"include_usage":true}});
    if let Some(n) = v["max_tokens"].as_u64() {
        request["max_tokens"] = json!(n.clamp(1, 512));
        request["chat_template_kwargs"] = json!({"enable_thinking":false});
    }
    let mut clean = HeaderMap::new();
    clean.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    route(
        st,
        g,
        Method::POST,
        path,
        "",
        &clean,
        Body::from(request.to_string()),
        limit,
        None,
        ip.is_loopback(),
    )
    .await
}
