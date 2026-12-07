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
    println!("cargo:rustc-env=PLINTH_CFG_REPO={repo}");
    println!("cargo:rustc-env=PLINTH_CFG_CLIENT_ID={client}");
    println!("cargo:rustc-env=PLINTH_CFG_UPDATE_ENDPOINT={endpoint}");
}

fn main() {
    release_config();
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

