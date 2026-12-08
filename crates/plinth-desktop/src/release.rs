//! Where this build says it lives: the repository, the update address, the GitHub OAuth client id.
//!
//! The values come from one place, `release-config.env` (or the environment variables of the same name at build time),
//! read by `build.rs`. Empty means "not configured". The checked-in file names the repository `Scorp1o117/plinth` and leaves the
//! OAuth client id empty (the first release opens the repository page for Star). The rest of the app only asks this module.

const REPO: &str = env!("PLINTH_CFG_REPO");
const CLIENT_ID: &str = env!("PLINTH_CFG_CLIENT_ID");
const ENDPOINT: &str = env!("PLINTH_CFG_UPDATE_ENDPOINT");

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
