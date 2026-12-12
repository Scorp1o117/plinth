//! Where this build says it lives: the repository, the update address, the GitHub OAuth client id.
//!
//! The values come from one place, `release-config.env` (or the environment variables of the same name at build time),
//! read by `build.rs`. Empty means "not configured". The checked-in file names the repository `Scorp1o117/plinth` and leaves the
//! OAuth client id empty (the first release opens the repository page for Star). The rest of the app only asks this module.

const REPO: &str = env!("PLINTH_CFG_REPO");
const CLIENT_ID: &str = env!("PLINTH_CFG_CLIENT_ID");
const ENDPOINT: &str = env!("PLINTH_CFG_UPDATE_ENDPOINT");
const MANIFEST_KEYS: &str = env!("PLINTH_CFG_UPDATE_MANIFEST_KEYS");

/// `owner/name` of the GitHub repository, if the build was configured with one.
pub fn repo() -> Option<&'static str> {
    Some(REPO).filter(|s| !s.is_empty())
}

pub fn client_id() -> &'static str {
    CLIENT_ID
}

/// Address of `latest.json`: the explicit address, else the one of the latest GitHub release of the repository.
pub fn update_endpoint() -> Option<String> {
    endpoint_for(REPO, ENDPOINT)
}

pub fn endpoint_for(repo: &str, explicit: &str) -> Option<String> {
    if !explicit.is_empty() {
        return Some(explicit.to_string());
    }
    (!repo.is_empty()).then(|| format!("https://github.com/{repo}/releases/latest/download/latest.json"))
}

/// The minisign keys this build embeds for the detached `latest.json.minisig` signature. Empty means the migration
/// mode: no key is known, so the unsigned manifest the 0.1.5–0.1.7 clients read is accepted and the card says so.
pub fn manifest_keys() -> Vec<plinth_core::appupdate::trust::ManifestKey> {
    manifest_keys_from(MANIFEST_KEYS)
}

pub fn manifest_keys_from(raw: &str) -> Vec<plinth_core::appupdate::trust::ManifestKey> {
    raw.split(|c: char| c == ',' || c.is_whitespace())
        .filter(|s| !s.is_empty())
        .filter_map(|s| plinth_core::appupdate::trust::ManifestKey::parse(s).ok())
        .collect()
}

/// The trust settings for the manifest channel: a key in this build makes the signature mandatory.
pub fn update_trust() -> plinth_core::appupdate::trust::Trust {
    plinth_core::appupdate::trust::Trust::required(manifest_keys())
}

/// The two sources a build knows without a setting: the GitHub release asset (what 0.1.5–0.1.7 reads) and the signed
/// copy on Pages. User mirrors are prepended by the desktop channel builder.
pub fn default_update_sources() -> Vec<plinth_core::appupdate::trust::SourceSpec> {
    plinth_core::appupdate::trust::default_sources(REPO)
}

/// The page of the release that carries `version`: where the full notes are, also when the manifest notes say nothing.
/// No repository or no version means no page to link to.
pub fn tag_url(version: &str) -> Option<String> {
    tag_url_for(REPO, version)
}

pub fn tag_url_for(repo: &str, version: &str) -> Option<String> {
    let v = version.trim();
    (!repo.is_empty() && !v.is_empty()).then(|| format!("https://github.com/{repo}/releases/tag/v{v}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_checked_in_default_names_the_repository_and_has_no_sign_in() {
        // A build that sets PLINTH_REPO or PLINTH_UPDATE_ENDPOINT is a differently configured build, not this test.
        if std::env::var_os("PLINTH_REPO").is_none() && std::env::var_os("PLINTH_UPDATE_ENDPOINT").is_none() {
            assert_eq!(repo(), Some("Scorp1o117/plinth"));
            assert_eq!(update_endpoint().as_deref(), Some("https://github.com/Scorp1o117/plinth/releases/latest/download/latest.json"));
            assert_eq!(tag_url("0.1.1").as_deref(), Some("https://github.com/Scorp1o117/plinth/releases/tag/v0.1.1"));
        }
        if std::env::var_os("PLINTH_GITHUB_CLIENT_ID").is_none() {
            assert_eq!(client_id(), "");
        }
    }

    #[test]
    fn the_embedded_manifest_keys_require_signed_updates() {
        use plinth_core::appupdate::trust::TrustMode;

        // Both the checked-in configuration and release overrides must enforce signatures.
        let trust = update_trust();
        assert!(!trust.keys.is_empty());
        assert!(matches!(trust.mode, TrustMode::Required));
    }

    #[test]
    fn manifest_key_parser_handles_empty_single_multiple_and_invalid_inputs() {
        assert!(manifest_keys_from("").is_empty());
        let k = "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3";
        assert_eq!(manifest_keys_from(k).len(), 1);
        assert_eq!(manifest_keys_from(&format!("{k}, {k}")).len(), 2);
        assert!(manifest_keys_from("not a key").is_empty());
    }

    #[test]
    fn the_default_sources_are_the_release_asset_and_pages() {
        let s = default_update_sources();
        assert!(s.iter().any(|s| s.label == "github" && s.manifest_url.contains("/releases/latest/download/latest.json")));
        assert!(s.iter().any(|s| s.label == "pages" && s.manifest_url == plinth_core::appupdate::trust::PAGES_MANIFEST_URL));
    }

    #[test]
    fn the_update_address_follows_the_repository_unless_one_is_given() {
        assert_eq!(endpoint_for("", ""), None);
        assert_eq!(endpoint_for("o/n", "").as_deref(), Some("https://github.com/o/n/releases/latest/download/latest.json"));
        assert_eq!(endpoint_for("o/n", "https://example.org/latest.json").as_deref(), Some("https://example.org/latest.json"));
    }

    #[test]
    fn the_release_page_follows_the_repository_and_the_version() {
        // The card links to the tag page of the version it shows, not to the newest release.
        assert_eq!(tag_url_for("o/n", "0.2.0").as_deref(), Some("https://github.com/o/n/releases/tag/v0.2.0"));
        assert_eq!(tag_url_for("o/n", " 0.1.1 ").as_deref(), Some("https://github.com/o/n/releases/tag/v0.1.1"));
        assert_eq!(tag_url_for("o/n", "0.1.0-rc.5").as_deref(), Some("https://github.com/o/n/releases/tag/v0.1.0-rc.5"));
        // Without a repository or a version there is no page to link to.
        assert_eq!(tag_url_for("", "0.2.0"), None);
        assert_eq!(tag_url_for("o/n", ""), None);
        assert_eq!(tag_url_for("o/n", "   "), None);
    }
}
