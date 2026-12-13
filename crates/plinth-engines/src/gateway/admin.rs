//! The gateway's own management page at `/admin`.
//!
//! Served from the same origin as the API, so the page's fetches are same-origin and the gateway's `Origin`/`Host` check
//! (see the parent module) stops another site from driving it. Since 0.1.8 it signs in with the management key and gets a
//! server-side session (an `HttpOnly` cookie plus a CSRF token; see [`super::session`]) — the key itself never enters the
//! browser's storage. A no-key LAN mode needs no sign-in, exactly as before. The page is plain HTML, CSS and ES modules with
//! no build step and no third-party code; it never shows a key or a token, and it does not read the session cookie (it
//! cannot: `HttpOnly`).
//!
//! The files live in `crates/plinth-engines/web/admin`. The state mapping in `state.mjs` is DOM-free so a Node test can
//! run it; the screenshots in `docs/evidence/admin-web` are made from these files too (`shot.mjs`).

use axum::body::Body;
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::Response;

/// The page and its two assets. `None` for anything else below `/admin`, so nothing else is served from here.
fn asset(path: &str) -> Option<(&'static str, &'static str)> {
    match path {
        "/admin" | "/admin/" | "/admin/index.html" => Some(("text/html; charset=utf-8", include_str!("../../web/admin/index.html"))),
        "/admin/style.css" => Some(("text/css; charset=utf-8", include_str!("../../web/admin/style.css"))),
        "/admin/app.js" => Some(("text/javascript; charset=utf-8", include_str!("../../web/admin/app.js"))),
        "/admin/state.mjs" => Some(("text/javascript; charset=utf-8", include_str!("../../web/admin/state.mjs"))),
        _ => None,
    }
}

/// True for the page and its assets (GET/HEAD only; nothing here changes anything).
pub fn is_asset(method: &axum::http::Method, path: &str) -> bool {
    matches!(*method, axum::http::Method::GET | axum::http::Method::HEAD) && (path == "/admin" || path.starts_with("/admin/"))
}

/// Serves one asset. An unknown file is 404 JSON, like the rest of the API, and never a directory listing.
pub fn serve(path: &str) -> Response {
    match asset(path) {
        Some((content_type, body)) => {
            let mut r = Response::new(Body::from(body));
            *r.status_mut() = StatusCode::OK;
            let h = r.headers_mut();
            h.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
            h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
            // The page never sends anything to another origin.
            h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"));
            h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
            h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
            r
        }
        None => {
            let mut r = Response::new(Body::from(serde_json::json!({"error": {"message": "there is no such admin file", "code": "route_not_found"}}).to_string()));
            *r.status_mut() = StatusCode::NOT_FOUND;
            r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
            r
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_page_and_its_assets_are_served() {
        for p in ["/admin", "/admin/", "/admin/style.css", "/admin/app.js", "/admin/state.mjs"] {
            assert!(asset(p).is_some(), "{p}");
        }
        for p in ["/admin/secret", "/admin/../settings.json", "/admin/content", "/adminx", "/admin/app.js.map"] {
            assert!(asset(p).is_none(), "{p}");
        }
        assert!(is_asset(&axum::http::Method::GET, "/admin"));
        assert!(is_asset(&axum::http::Method::HEAD, "/admin/app.js"));
        assert!(!is_asset(&axum::http::Method::POST, "/admin"));
    }

    /// Nothing that looks like a secret may be in the page, and it keeps no key in the browser: the sign-in answer is a
    /// session cookie with a CSRF token, and the key itself goes nowhere but the login request.
    #[test]
    fn the_page_holds_no_key_and_loads_nothing_from_elsewhere() {
        let page = format!("{}{}{}", include_str!("../../web/admin/index.html"), include_str!("../../web/admin/app.js"), include_str!("../../web/admin/state.mjs"));
        // Field *names* such as `hf_token` are not secrets; a secret is a token-shaped run of characters after the prefix.
        for prefix in ["hf_", "sk-", "PLINTH_"] {
            let mut from = 0;
            while let Some(i) = page[from..].find(prefix) {
                let at = from + i + prefix.len();
                let tail: String = page[at..].chars().take(24).collect();
                let looks_like_a_secret = tail.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').count() >= 20;
                assert!(!looks_like_a_secret, "the page contains a {prefix}… token");
                from = at;
            }
        }
        // No storage of any kind holds a credential: the session lives in an HttpOnly cookie the script cannot read.
        for forbidden in ["localStorage", "sessionStorage", "document.cookie"] {
            assert!(!page.contains(forbidden), "the page uses {forbidden}");
        }
        // The CSRF token does travel with what changes something, from the page's own memory of the sign-in answer.
        assert!(page.contains("x-plinth-csrf"), "state-changing requests carry the CSRF token");
        assert!(page.contains("credentials: 'same-origin'"), "the cookie goes to this origin only");
        // Nothing is loaded from another host (placeholder text such as `http://127.0.0.1:7890` is a hint, not a load).
        let html = index_html();
        for attr in ["src=\"http", "href=\"http"] {
            assert!(!html.contains(attr), "the page loads something from another host: {attr}");
        }
        assert!(!html.contains("https://"), "no external stylesheet, font or image");
    }

    fn index_html() -> &'static str {
        include_str!("../../web/admin/index.html")
    }

    #[test]
    fn the_page_is_chinese_and_english_and_fits_a_phone() {
        let html = index_html();
        assert!(html.contains("lang=\"zh-CN\""), "Chinese first, like the app");
        assert!(html.contains("data-i18n"));
        assert!(html.contains("viewport"), "a narrow window must not zoom the page out");
        assert!(stacked_layout(), "the sections stack below 720px");
    }

    fn stacked_layout() -> bool {
        include_str!("../../web/admin/style.css").contains("@media (max-width: 720px)")
    }

    /// `/admin` without the trailing slash is the address the app shows, and there a relative `./style.css` resolves to
    /// `/style.css` and 404s (the page then renders without its script or its styles). Every address in the page must be
    /// absolute, below `/admin/`, and served by this module.
    #[test]
    fn the_page_names_only_assets_this_module_serves() {
        let html = index_html();
        let mut named = 0;
        for attr in ["href=\"", "src=\""] {
            for rest in html.split(attr).skip(1) {
                let url = rest.split('"').next().unwrap_or("");
                if url.is_empty() || url.starts_with('#') || url.starts_with("#") {
                    continue;
                }
                // The icon is embedded (see its own test below); it is not a file this module serves.
                if url.starts_with("data:image/") {
                    continue;
                }
                named += 1;
                assert!(url.starts_with("/admin/"), "{url} must be absolute below /admin, or it 404s at /admin");
                assert!(asset(url).is_some(), "{url} is not a file this module serves");
            }
        }
        assert_eq!(named, 2, "the stylesheet and the module");
        // The module imports the state module from the same folder; both are served here.
        assert!(include_str!("../../web/admin/app.js").contains("from './state.mjs'"));
        assert!(asset("/admin/state.mjs").is_some());
    }

    /// The icon travels inside the page, and the page's own CSP allows a data image: the browser must not ask for
    /// `/favicon.ico` (on a gateway in key mode that request carries no key and is counted as a wrong one).
    #[test]
    fn the_icon_is_embedded_and_the_pages_csp_allows_it() {
        let html = index_html();
        assert!(html.contains("<link rel=\"icon\" type=\"image/svg+xml\" href=\"data:image/svg+xml,"), "an inline SVG icon");
        assert!(!html.contains("href=\"/favicon.ico\""), "the page never refers to the root icon it would otherwise be asked for");
        let page = serve("/admin");
        let csp = page.headers().get(header::CONTENT_SECURITY_POLICY).and_then(|v| v.to_str().ok()).unwrap_or("");
        assert!(csp.contains("img-src 'self' data:"), "the icon's data: URL must be allowed by the page's CSP: {csp}");
    }
}
