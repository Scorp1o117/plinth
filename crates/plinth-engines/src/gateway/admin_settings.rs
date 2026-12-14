//! Editing the program's settings from `/admin`: what a patch may say, and how a settings view is made safe to send.
//!
//! The gateway validates every field here before the program behind it sees anything (and the program validates again,
//! with its own rules: the gateway's checks are the boundary, not a second opinion). Two rules hold everywhere:
//!
//! * **A secret is write-only.** The view masks every secret to `{"set": true|false}`; a patch may carry a new value or
//!   an empty string to clear it, and the value is never echoed, logged or put in an error. This is done *again* on the
//!   way out (`sanitize`), so a program that returns a secret by mistake cannot leak it through this endpoint.
//! * **An error names the field, never its value.** A rejected `hf_token` says which field was refused; the sentence does
//!   not repeat what was typed.
//!
//! Nothing here touches the disk, so the rules are testable without a program behind them.

use std::path::Path;

use serde_json::{json, Map, Value};

/// A rejected patch: the field, and a short English reason for the log. The page words it from the field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchError {
    pub field: &'static str,
    pub why: &'static str,
}

impl PatchError {
    fn new(field: &'static str, why: &'static str) -> Self {
        Self { field, why }
    }

    /// The error body: stable code and parameters, like the rest of the API.
    pub fn json(&self) -> Value {
        json!({"error": {
            "message": format!("the setting {} is not valid: {}", self.field, self.why),
            "type": "invalid_request",
            "code": "settings_invalid",
            "params": {"field": self.field, "why": self.why},
        }})
    }
}

/// The longest endpoint or path accepted; anything longer is a mistake or an attack.
const MAX_URL: usize = 200;
const MAX_PATH: usize = 1024;
const MAX_SECRET: usize = 300;
const MAX_ENDPOINTS: usize = 8;
/// The custom access key the settings page accepts (0.1.9): 16 to 128 printable ASCII characters without spaces, the
/// same rule as `plinth_runtime::settings::custom_access_key`. The generated key (43 characters) always passes.
const MIN_ACCESS_KEY: usize = 16;
const MAX_ACCESS_KEY: usize = 128;

fn bad(field: &'static str, why: &'static str) -> PatchError {
    PatchError::new(field, why)
}

fn check_url(field: &'static str, v: &Value) -> Result<String, PatchError> {
    let s = v.as_str().ok_or_else(|| bad(field, "must be a string"))?.trim().trim_end_matches('/').to_string();
    if s.is_empty() || s.len() > MAX_URL {
        return Err(bad(field, "must be an http:// or https:// address"));
    }
    let rest = s.strip_prefix("https://").or_else(|| s.strip_prefix("http://")).ok_or_else(|| bad(field, "must be an http:// or https:// address"))?;
    if rest.is_empty() || rest.starts_with('/') || rest.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(bad(field, "must be an http:// or https:// address"));
    }
    Ok(s)
}

fn check_optional_url(field: &'static str, v: &Value) -> Result<Value, PatchError> {
    if v.is_null() {
        return Ok(Value::Null);
    }
    let s = v.as_str().ok_or_else(|| bad(field, "must be a string"))?.trim().to_string();
    if s.is_empty() {
        return Ok(json!(""));
    }
    check_url(field, &json!(s)).map(|u| json!(u))
}

fn check_url_list(field: &'static str, v: &Value, min: usize) -> Result<Value, PatchError> {
    let a = v.as_array().ok_or_else(|| bad(field, "must be a list of addresses"))?;
    if a.len() < min || a.len() > MAX_ENDPOINTS {
        return Err(bad(field, if min == 0 { "must hold at most 8 addresses" } else { "must hold 1 to 8 addresses" }));
    }
    let mut out: Vec<Value> = Vec::new();
    for item in a {
        let u = check_url(field, item)?;
        if !out.iter().any(|o| o.as_str() == Some(u.as_str())) {
            out.push(json!(u));
        }
    }
    Ok(Value::Array(out))
}

/// A path a library may be. Absolute, no `..`, no control characters, not too long, and it must be a folder on this PC
/// (the gateway runs where the program does). The folder is not created, moved or written; only looked at.
fn check_library_path(v: &Value) -> Result<Value, PatchError> {
    const FIELD: &str = "library.active";
    let s = v.as_str().ok_or_else(|| bad(FIELD, "must be a folder path"))?.trim().to_string();
    if s.is_empty() || s.len() > MAX_PATH {
        return Err(bad(FIELD, "must be a folder path"));
    }
    if s.chars().any(|c| c.is_control()) || s.split(['/', '\\']).any(|p| p == "..") {
        return Err(bad(FIELD, "must be a plain folder path, without .. segments"));
    }
    let path = Path::new(&s);
    if !path.is_absolute() {
        return Err(bad(FIELD, "must be an absolute folder path"));
    }
    match std::fs::metadata(path) {
        Ok(m) if m.is_dir() => Ok(json!(s)),
        Ok(_) => Err(bad(FIELD, "is a file, not a folder")),
        Err(_) => Err(bad(FIELD, "is not a folder on this PC")),
    }
}

/// The engine ids a load may name. Kept here (not read from the program) so a patch cannot smuggle an unknown id in.
pub const ENGINES: [&str; 4] = ["llama_cpp", "strata", "polystrata", "basalt"];

fn check_bool(map: &Map<String, Value>, key: &str, field: &'static str, out: &mut Map<String, Value>) -> Result<(), PatchError> {
    if let Some(v) = map.get(key) {
        let b = v.as_bool().ok_or_else(|| bad(field, "must be true or false"))?;
        out.insert(key.into(), json!(b));
    }
    Ok(())
}

fn check_secret(map: &Map<String, Value>, key: &str, field: &'static str, out: &mut Map<String, Value>) -> Result<(), PatchError> {
    let Some(v) = map.get(key) else { return Ok(()) };
    let s = v.as_str().ok_or_else(|| bad(field, "must be a string"))?.trim().to_string();
    if !s.is_empty() && (s.len() > MAX_SECRET || s.chars().any(|c| c.is_control())) {
        // the sentence never repeats the value: it may be a secret somebody pasted by mistake
        return Err(bad(field, "must be at most 300 characters without control characters"));
    }
    out.insert(key.into(), json!(s));
    Ok(())
}

/// The access key a person types (0.1.9). Unlike the other secrets, an empty value is refused: key mode cannot run
/// without one. The sentence names the rule, never the typed value (it may be a secret somebody pasted by mistake).
fn check_access_key(map: &Map<String, Value>, key: &str, field: &'static str, out: &mut Map<String, Value>) -> Result<(), PatchError> {
    let Some(v) = map.get(key) else { return Ok(()) };
    let s = v.as_str().ok_or_else(|| bad(field, "must be a string"))?.trim().to_string();
    if s.len() < MIN_ACCESS_KEY || s.len() > MAX_ACCESS_KEY || !s.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        return Err(bad(field, "must be 16 to 128 printable characters without spaces"));
    }
    out.insert(key.into(), json!(s));
    Ok(())
}

/// Validates a settings patch and returns the canonical patch for the program: only the fields that were sent, each
/// normalised. An unknown field is refused (so a typo cannot look saved), a wrong type is refused, and a secret is
/// passed through without being echoed anywhere.
pub fn validate_patch(body: &Value) -> Result<Value, PatchError> {
    let root = body.as_object().ok_or_else(|| bad("body", "must be a JSON object"))?;
    let mut out = Map::new();
    for (key, v) in root {
        match key.as_str() {
            "library" | "model_library" => {
                let path = match v {
                    Value::String(_) => check_library_path(v)?,
                    Value::Object(m) => match m.get("active") {
                        Some(p) => check_library_path(p)?,
                        None => continue,
                    },
                    _ => return Err(bad("library.active", "must be a folder path")),
                };
                let mut lib = out.remove("library").and_then(|l| l.as_object().cloned()).unwrap_or_default();
                lib.insert("active".into(), path);
                out.insert("library".into(), Value::Object(lib));
            }
            "engines" | "engine" => {
                let m = v.as_object().ok_or_else(|| bad("engines.load_default", "must be an object"))?;
                if let Some(e) = m.get("load_default") {
                    let id = e.as_str().ok_or_else(|| bad("engines.load_default", "must be an engine id"))?;
                    if !ENGINES.contains(&id) {
                        return Err(bad("engines.load_default", "must be one of llama_cpp, strata, polystrata, basalt"));
                    }
                    out.insert("engines".into(), json!({"load_default": id}));
                }
            }
            "network" => {
                let m = v.as_object().ok_or_else(|| bad("network.proxy", "must be an object"))?;
                if let Some(p) = m.get("proxy") {
                    let u = check_optional_url("network.proxy", p)?;
                    out.insert("network".into(), json!({"proxy": u}));
                }
            }
            "sources" | "downloads" => {
                let m = v.as_object().ok_or_else(|| bad("sources", "must be an object"))?;
                let mut s = Map::new();
                if let Some(o) = m.get("order") {
                    let order = o.as_str().ok_or_else(|| bad("sources.order", "must be a source order"))?;
                    // the settings crate's own spellings; anything else is refused rather than guessed
                    if !matches!(order, "hf_first" | "modelscope_first" | "modelscope_only" | "huggingface" | "huggingface_first") {
                        return Err(bad("sources.order", "must be hf_first, modelscope_first or modelscope_only"));
                    }
                    s.insert("order".into(), json!(match order {
                        "huggingface" | "huggingface_first" => "hf_first",
                        other => other,
                    }));
                }
                if let Some(v) = m.get("hf_endpoints") {
                    s.insert("hf_endpoints".into(), check_url_list("sources.hf_endpoints", v, 1)?);
                }
                if let Some(v) = m.get("modelscope_endpoints") {
                    s.insert("modelscope_endpoints".into(), check_url_list("sources.modelscope_endpoints", v, 0)?);
                }
                if let Some(v) = m.get("github_mirrors") {
                    s.insert("github_mirrors".into(), check_url_list("sources.github_mirrors", v, 0)?);
                }
                if !s.is_empty() {
                    out.insert("sources".into(), Value::Object(s));
                }
            }
            "lan" | "network.lan" => {
                let m = v.as_object().ok_or_else(|| bad("lan.enabled", "must be an object"))?;
                let mut l = Map::new();
                check_bool(m, "enabled", "lan.enabled", &mut l)?;
                check_bool(m, "require_key", "lan.require_key", &mut l)?;
                check_bool(m, "management_remote", "lan.management_remote", &mut l)?;
                if let Some(p) = m.get("port") {
                    let n = p.as_u64().ok_or_else(|| bad("lan.port", "must be a port number"))?;
                    if !(1024..=65535).contains(&n) {
                        return Err(bad("lan.port", "must be between 1024 and 65535"));
                    }
                    l.insert("port".into(), json!(n));
                }
                if !l.is_empty() {
                    out.insert("lan".into(), Value::Object(l));
                }
            }
            "updates" => {
                let m = v.as_object().ok_or_else(|| bad("updates.mode", "must be an object"))?;
                let mut u = Map::new();
                if let Some(mode) = m.get("mode") {
                    let s = mode.as_str().ok_or_else(|| bad("updates.mode", "must be auto or remind"))?;
                    if !matches!(s, "auto" | "remind") {
                        return Err(bad("updates.mode", "must be auto or remind"));
                    }
                    u.insert("mode".into(), json!(s));
                }
                if let Some(e) = m.get("endpoint") {
                    let s = check_optional_url("updates.endpoint", e)?;
                    if s.as_str().is_some_and(|s| !s.is_empty() && !s.starts_with("https://")) {
                        return Err(bad("updates.endpoint", "must be an https:// address"));
                    }
                    u.insert("endpoint".into(), s);
                }
                if !u.is_empty() {
                    out.insert("updates".into(), Value::Object(u));
                }
            }
            "secrets" => {
                let m = v.as_object().ok_or_else(|| bad("secrets", "must be an object"))?;
                let mut s = Map::new();
                for (k, field) in [("hf_token", "secrets.hf_token"), ("modelscope_token", "secrets.modelscope_token")] {
                    check_secret(m, k, field, &mut s)?;
                }
                if let Some(v) = m.get("management_key") {
                    let key = v.as_str().ok_or_else(|| bad("secrets.management_key", "must be a string"))?;
                    let key = plinth_runtime::settings::custom_management_key(key)
                        .map_err(|_| bad("secrets.management_key", "must be 20 to 128 printable ASCII characters without spaces"))?;
                    s.insert("management_key".into(), json!(key));
                }
                check_access_key(m, "access_key", "secrets.access_key", &mut s)?;
                if !s.is_empty() {
                    out.insert("secrets".into(), Value::Object(s));
                }
            }
            "language" => {
                let l = v.as_str().ok_or_else(|| bad("language", "must be zh-CN or en"))?;
                if !matches!(l, "zh-CN" | "en") {
                    return Err(bad("language", "must be zh-CN or en"));
                }
                out.insert("language".into(), json!(l));
            }
            other => return Err(bad("unknown", if other.is_empty() { "is not a setting" } else { "is not a setting this gateway knows" })),
        }
    }
    // A listener rebind can fail after a key has already been committed.
    // Keep rotation and network changes in separate requests.
    if out.contains_key("lan") && out.get("secrets").is_some_and(|v| v.get("management_key").is_some()) {
        return Err(bad("secrets.management_key", "save LAN changes separately from a management key"));
    }
    if out.is_empty() {
        return Err(bad("body", "names no setting"));
    }
    Ok(Value::Object(out))
}

/// True for a key whose value is a secret: a token, a key or a password. A switch such as `require_key` is not one, and
/// neither is the boolean `keys` a view might carry.
fn is_secret_key(k: &str) -> bool {
    let lower = k.to_ascii_lowercase();
    const EXACT: [&str; 9] = ["key", "token", "secret", "password", "api_key", "access_key", "management_key", "hf_token", "modelscope_token"];
    const SUFFIX: [&str; 8] = ["_token", "_secret", "_password", "_api_key", "_access_key", "_management_key", "_hf_token", "_modelscope_token"];
    EXACT.contains(&lower.as_str()) || SUFFIX.iter().any(|s| lower.ends_with(s))
}

/// Replaces every secret in a settings view with `{"set": true|false}`. Run on everything the program returns, so a
/// program that forgets to mask cannot leak a key through `/admin`.
pub fn sanitize(v: &mut Value) {
    match v {
        Value::Object(m) => {
            for (k, val) in m.iter_mut() {
                if is_secret_key(k) {
                    let set = match val {
                        Value::Null => false,
                        Value::String(s) => !s.trim().is_empty(),
                        // an already masked value stays as it is
                        Value::Object(o) => o.get("set").and_then(Value::as_bool).unwrap_or(true),
                        _ => true,
                    };
                    *val = json!({"set": set});
                } else {
                    sanitize(val);
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(sanitize),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn a_good_patch_is_normalised_field_by_field() {
        let d = dir();
        let lib = d.path().to_string_lossy().to_string();
        let body = json!({
            "library": {"active": lib},
            "engines": {"load_default": "strata"},
            "network": {"proxy": " http://127.0.0.1:7890/ "},
            "sources": {"order": "huggingface_first", "hf_endpoints": ["https://huggingface.co/", "https://huggingface.co"], "modelscope_endpoints": [], "github_mirrors": ["https://ghproxy.example/"]},
            "lan": {"enabled": true, "require_key": false, "port": 17870, "management_remote": false},
            "updates": {"mode": "remind", "endpoint": ""},
            "secrets": {"hf_token": "hf_abcdefghij", "modelscope_token": ""},
            "language": "en",
        });
        let p = validate_patch(&body).unwrap();
        assert_eq!(p["library"]["active"], json!(lib));
        assert_eq!(p["engines"]["load_default"], "strata");
        assert_eq!(p["network"]["proxy"], "http://127.0.0.1:7890", "trimmed, one trailing slash less");
        assert_eq!(p["sources"]["order"], "hf_first", "the settings crate's spelling");
        assert_eq!(p["sources"]["hf_endpoints"].as_array().unwrap().len(), 1, "de-duplicated");
        assert_eq!(p["lan"]["port"], 17870);
        assert_eq!(p["updates"]["endpoint"], "");
        assert_eq!(p["secrets"]["hf_token"], "hf_abcdefghij", "the patch carries the new secret on, not a mask");
        assert_eq!(p["language"], "en");
    }

    #[test]
    fn a_rejected_field_names_the_field_and_never_the_value() {
        let d = dir();
        let lib = d.path().to_string_lossy().to_string();
        let cases: Vec<(Value, &str)> = vec![
            (json!({"lan": {"port": 80}}), "lan.port"),
            (json!({"lan": {"port": "17870"}}), "lan.port"),
            (json!({"lan": {"enabled": "yes"}}), "lan.enabled"),
            (json!({"network": {"proxy": "ftp://x"}}), "network.proxy"),
            (json!({"network": {"proxy": "http://"}}), "network.proxy"),
            (json!({"sources": {"order": "whatever"}}), "sources.order"),
            (json!({"sources": {"hf_endpoints": []}}), "sources.hf_endpoints"),
            (json!({"sources": {"github_mirrors": ["not a url"]}}), "sources.github_mirrors"),
            (json!({"updates": {"mode": "always"}}), "updates.mode"),
            (json!({"updates": {"endpoint": "http://example.com/u"}}), "updates.endpoint"),
            (json!({"engines": {"load_default": "magic"}}), "engines.load_default"),
            (json!({"language": "fr"}), "language"),
            (json!({"library": {"active": "relative/folder"}}), "library.active"),
            (json!({"library": {"active": "/nope/definitely/missing"}}), "library.active"),
            (json!({"library": {"active": ""}}), "library.active"),
            (json!({"secrets": {"management_key": "short"}}), "secrets.management_key"),
            (json!({"secrets": {"hf_token": {"set": true}}}), "secrets.hf_token"),
            (json!({"typo": 1}), "unknown"),
            (json!({}), "body"),
            (json!("not an object"), "body"),
        ];
        for (body, field) in cases {
            let e = validate_patch(&body).expect_err(&format!("{body} must be refused"));
            assert_eq!(e.field, field, "{body}");
            assert_eq!(e.json()["error"]["code"], "settings_invalid");
            assert_eq!(e.json()["error"]["params"]["field"], field);
        }
        // a folder is accepted, a file is not
        assert!(validate_patch(&json!({"library": {"active": lib}})).is_ok());
        let file = d.path().join("a-file");
        std::fs::write(&file, b"x").unwrap();
        let e = validate_patch(&json!({"library": {"active": file.to_string_lossy()}})).unwrap_err();
        assert_eq!((e.field, e.why), ("library.active", "is a file, not a folder"));
        // a path with .. is refused before it is looked at
        let e = validate_patch(&json!({"library": {"active": format!("{lib}/../x")}})).unwrap_err();
        assert_eq!(e.field, "library.active");
        // and a control character is not a path
        let e = validate_patch(&json!({"library": {"active": format!("{lib}\u{7}")}})).unwrap_err();
        assert_eq!(e.field, "library.active");
    }

    #[test]
    fn a_custom_access_key_is_accepted_only_when_it_passes_the_rule() {
        // 16 to 128 printable ASCII characters, no spaces; the generated 43-character key passes.
        let good = ["abcdefghijklmnop".to_string(), "0123456789abcdef".to_string(), "my-own_key.0123456789".to_string(), "k".repeat(128)];
        for g in &good {
            let p = validate_patch(&json!({ "secrets": { "access_key": format!("  {g}  ") } })).unwrap();
            assert_eq!(p["secrets"]["access_key"], json!(g), "trimmed and passed on");
        }
        // the gateway uses the same rule as the runtime: both accept the generated key of an older version
        let generated = plinth_runtime::settings::generate_access_key().unwrap();
        assert!(validate_patch(&json!({ "secrets": { "access_key": generated } })).is_ok());

        let bad = [
            "".to_string(),
            "     ".to_string(),
            "short".to_string(),
            "abcdefghijklmno".to_string(),
            "abcdefgh ijklmnop".to_string(),
            "abcdefghijkl\nmnop".to_string(),
            "abcdefghijklmnop\u{4e2d}".to_string(),
            "k".repeat(129),
        ];
        for b in &bad {
            let e = validate_patch(&json!({ "secrets": { "access_key": b } })).expect_err(b);
            assert_eq!(e.field, "secrets.access_key");
            assert_eq!(e.why, "must be 16 to 128 printable characters without spaces");
            let body = e.json().to_string();
            // the error names the field and the rule, never the value that was refused
            if !b.trim().is_empty() {
                assert!(!body.contains(b.trim()), "the refused value was repeated: {body}");
            }
        }
    }

    #[test]
    fn a_secret_is_masked_on_the_way_out_whatever_the_program_returned() {
        let mut v = json!({
            "secrets": {"hf_token": "hf_secret_value", "modelscope_token": null, "management_key": "m-0123456789abcdefghij", "access_key": "k-0123456789abcdefghij"},
            "lan": {"enabled": true, "require_key": false},
            "engines": [{"id": "llama_cpp", "token": "nested", "label": "llama.cpp"}],
            "token_set": true,
        });
        sanitize(&mut v);
        assert_eq!(v["secrets"]["hf_token"], json!({"set": true}));
        assert_eq!(v["secrets"]["modelscope_token"], json!({"set": false}));
        assert_eq!(v["secrets"]["management_key"], json!({"set": true}));
        assert_eq!(v["secrets"]["access_key"], json!({"set": true}));
        assert_eq!(v["lan"]["require_key"], false, "a switch is not a secret");
        assert_eq!(v["engines"][0]["token"], json!({"set": true}), "also nested");
        assert_eq!(v["engines"][0]["label"], "llama.cpp");
        let text = v.to_string();
        for secret in ["hf_secret_value", "m-0123456789abcdefghij", "k-0123456789abcdefghij", "nested"] {
            assert!(!text.contains(secret), "{secret} leaked in {text}");
        }
    }

    #[test]
    fn an_already_masked_view_is_stable() {
        let mut v = json!({"secrets": {"hf_token": {"set": true}}});
        sanitize(&mut v);
        assert_eq!(v["secrets"]["hf_token"], json!({"set": true}));
    }

    #[test]
    fn the_engine_list_is_the_four_the_program_knows() {
        for id in ENGINES {
            assert!(validate_patch(&json!({"engines": {"load_default": id}})).is_ok(), "{id}");
        }
    }
}
