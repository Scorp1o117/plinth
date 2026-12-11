// Stages the shared design assets (tokens, icon sprite, brand marks) into ui/vendor/ so the webview
// loads them from its own origin. The sources stay single: design/tokens, design/icons, design/brand.
use std::{fs, path::Path};

fn copy(src: &Path, dst: &Path) {
    if let Some(p) = dst.parent() {
        fs::create_dir_all(p).unwrap();
    }
    fs::copy(src, dst).unwrap_or_else(|e| panic!("copy {} -> {}: {e}", src.display(), dst.display()));
    println!("cargo:rerun-if-changed={}", src.display());
}

/// One build-time config: `release-config.env`, overridden by environment variables of the same name.
/// Empty means "not configured" (the default). The values reach the code as compile-time constants (src/release.rs).
fn release_config() {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("release-config.env");
    println!("cargo:rerun-if-changed={}", file.display());
    let text = fs::read_to_string(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
    let from_file = |key: &str| -> String {
        text.lines()
            .map(str::trim)
            .filter(|l| !l.starts_with('#'))
            .find_map(|l| l.strip_prefix(key).and_then(|r| r.strip_prefix('=')))
            .map(|v| v.trim().trim_matches('"').to_string())
            .unwrap_or_default()
    };
    let get = |key: &str| -> String {
        println!("cargo:rerun-if-env-changed={key}");
        match std::env::var(key) {
            Ok(v) if !v.trim().is_empty() => v.trim().to_string(),
            _ => from_file(key),
        }
    };
    let (repo, client, endpoint) = (get("PLINTH_REPO"), get("PLINTH_GITHUB_CLIENT_ID"), get("PLINTH_UPDATE_ENDPOINT"));
    let manifest_keys = get("PLINTH_UPDATE_MANIFEST_KEYS");
    let name_ok = |s: &str| !s.is_empty() && s.len() <= 100 && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if !repo.is_empty() {
        let mut p = repo.split('/');
        let ok = matches!((p.next(), p.next(), p.next()), (Some(a), Some(b), None) if name_ok(a) && name_ok(b));
        assert!(ok, "PLINTH_REPO must look like owner/name, got {repo:?}");
    }
    assert!(client.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')), "PLINTH_GITHUB_CLIENT_ID has odd characters");
    // A release configuration is https only (no loopback exception) and the address must have a real host.
    let https_with_host = |u: &str| {
        u.strip_prefix("https://").is_some_and(|rest| {
            let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
            !authority.is_empty() && !authority.starts_with(':') && !authority.contains('@') && !authority.chars().any(char::is_whitespace)
        })
    };
    assert!(endpoint.is_empty() || https_with_host(&endpoint), "PLINTH_UPDATE_ENDPOINT must be an https:// address with a host, got {endpoint:?}");
    // Each manifest key is the base64 of `Ed` + 8-byte key id + 32-byte Ed25519 key: 42 bytes. A typo here would make
    // every update check refuse the signed channel, so it fails the build instead.
    for key in manifest_keys.split(|c: char| c == ',' || c.is_whitespace()).filter(|s| !s.is_empty()) {
        assert!(base64_len(key) == Some(42), "PLINTH_UPDATE_MANIFEST_KEYS has a value that is not a 42-byte base64 minisign key");
        let bytes = base64_decode(key).expect("base64");
        assert!(&bytes[0..2] == b"Ed" || &bytes[0..2] == b"ED", "PLINTH_UPDATE_MANIFEST_KEYS must be Ed25519 minisign keys");
    }
    println!("cargo:rustc-env=PLINTH_CFG_REPO={repo}");
    println!("cargo:rustc-env=PLINTH_CFG_CLIENT_ID={client}");
    println!("cargo:rustc-env=PLINTH_CFG_UPDATE_ENDPOINT={endpoint}");
    // One cargo directive is one line: normalise any multi-line environment value to comma-separated keys.
    let manifest_keys = manifest_keys.split_whitespace().collect::<Vec<_>>().join(",");
    println!("cargo:rustc-env=PLINTH_CFG_UPDATE_MANIFEST_KEYS={manifest_keys}");
}

/// The app identifier from `tauri.conf.json`: the AppUserModelID Windows carries on the shortcuts and on the process,
/// and the app id a notification reports. Read here, like the release configuration above, so that the string lives in
/// that one file instead of being typed again in Rust or in the installer (tauri-bundler fills `${BUNDLEID}` with it).
fn app_identifier() {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("tauri.conf.json");
    println!("cargo:rerun-if-changed={}", file.display());
    let text = fs::read_to_string(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
    let conf: serde_json::Value = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
    let identifier = conf.get("identifier").and_then(serde_json::Value::as_str).unwrap_or_default().trim().to_string();
    assert!(!identifier.is_empty(), "tauri.conf.json has no identifier");
    // The same string is a toast app id, a shortcut property and the value of an NSIS `!define` (tauri-bundler puts it
    // in for {{bundle_id}}): a quote, a `$` or a `;` would not survive the last one, and a space would not survive Windows.
    assert!(
        identifier.len() <= 128 && identifier.chars().all(|c| c.is_ascii_graphic() && !matches!(c, '"' | '$' | ';')),
        "tauri.conf.json: identifier {identifier:?} must be printable ASCII without quotes, $ or ;"
    );
    println!("cargo:rustc-env=PLINTH_APP_IDENTIFIER={identifier}");
}

/// The number of bytes a padded standard base64 value encodes, or `None` for a character outside the alphabet.
fn base64_len(s: &str) -> Option<usize> {
    if s.is_empty() || s.len() % 4 != 0 {
        return None;
    }
    let pad = s.bytes().rev().take_while(|b| *b == b'=').count();
    if pad > 2 {
        return None;
    }
    if !s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=')) {
        return None;
    }
    Some(s.len() / 4 * 3 - pad)
}

fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let v = |c: u8| -> Option<u8> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        })
    };
    let mut out = Vec::new();
    for chunk in s.as_bytes().chunks(4) {
        if chunk.len() != 4 {
            return None;
        }
        let pad = chunk.iter().filter(|b| **b == b'=').count();
        let a = u32::from(v(chunk[0])?);
        let b = u32::from(v(chunk[1])?);
        let c = if chunk[2] == b'=' { 0 } else { u32::from(v(chunk[2])?) };
        let d = if chunk[3] == b'=' { 0 } else { u32::from(v(chunk[3])?) };
        let n = (a << 18) | (b << 12) | (c << 6) | d;
        out.push((n >> 16) as u8);
        if pad < 2 {
            out.push((n >> 8) as u8);
        }
        if pad < 1 {
            out.push(n as u8);
        }
    }
    Some(out)
}

fn main() {
    release_config();
    app_identifier();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../design");
    let v = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/vendor");
    copy(&root.join("tokens/tokens.css"), &v.join("tokens.css"));
    // The sprite is loaded as an external file, so the page stylesheet cannot reach inside it. The knock-out strokes
    // (class k) therefore carry their colour as a presentation attribute that reads the page-level --icon-knock.
    let sprite = fs::read_to_string(root.join("icons/sprite.svg")).expect("sprite.svg");
    fs::write(v.join("sprite.svg"), sprite.replace(r#"class="k""#, r#"class="k" stroke="var(--icon-knock, currentColor)""#)).unwrap();
    println!("cargo:rerun-if-changed={}", root.join("icons/sprite.svg").display());
    // Component styles shared with the mockups; css/desktop.css only adds what the app needs on top.
    copy(&root.join("mockups/app.css"), &v.join("mockup.css"));
    for f in ["favicon.svg", "plinth-mark-small-slab.svg", "plinth-app-slab.svg"] {
        copy(&root.join("brand/icons").join(f), &v.join("brand").join(f));
    }
    println!("cargo:rerun-if-changed=ui");
    tauri_build::build();
}

