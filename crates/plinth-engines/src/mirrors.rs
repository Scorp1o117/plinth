//! Ordered mirrors for every file Plinth downloads to install and update an engine.
//!
//! A mirror is only ever a **byte carrier**: it is asked for the same file at the same official
//! address, `<mirror>/<official url>`, and the bytes it delivers are checked against the size and
//! SHA-256 that Plinth's pins or its signed engine manifest publish (§6 of
//! `docs/network-audit-china-no-vpn.md`). Nothing a mirror says about a version, a checksum or a
//! size is used, so adding a mirror cannot make an install weaker.
//!
//! * **Order.** Every configured mirror, in the order the person set them, and the official address
//!   last. The official address is never dropped: a mirror is tried before it, not instead of it.
//! * **Hosts.** The rule applies to the hosts every engine asset comes from — `github.com`,
//!   `codeload.github.com`, `raw.githubusercontent.com` and `developer.download.nvidia.com`. A URL
//!   on any other host is fetched from that host itself, so a mirror is never handed an address it
//!   was not meant to proxy.
//! * **Bedrock.** An empty list means the official address only (`PLINTH_NO_MIRROR`), and the
//!   shipped default (`DEFAULT_MIRRORS`) is what a settings file without its own list gets, exactly
//!   as before this list was used for every asset.
//!
//! The per-source timeout belongs to the downloader ([`crate::download::RuntimeDownloader::for_engine_assets`]):
//! a mirror that sends no byte for [`SOURCE_READ_TIMEOUT`] is left for the next candidate.

use std::time::Duration;

/// The hosts whose files a mirror may carry.
pub const MIRROR_HOSTS: &[&str] = &["github.com", "codeload.github.com", "raw.githubusercontent.com", "developer.download.nvidia.com"];

/// The mirrors used when the caller has none of its own: the same default `settings.json` is written with.
pub const DEFAULT_MIRRORS: &[&str] = &["https://gh-proxy.com"];

/// A source that sends no byte for this long has failed, and the next mirror (or the official
/// address) is tried.
pub const SOURCE_READ_TIMEOUT: Duration = Duration::from_secs(20);

/// The ordered mirror list of an install or an update.
///
/// Cheap to clone and immutable once built; the install paths pass it down instead of reading the
/// settings in the middle of a download.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EngineMirrors {
    prefixes: Vec<String>,
    /// The hosts a mirror is used for. [`MIRROR_HOSTS`] unless a caller (a test) names its own.
    hosts: Vec<String>,
}

impl EngineMirrors {
    /// No mirror: the official address only (what `PLINTH_NO_MIRROR` asks for).
    pub fn none() -> Self {
        Self { prefixes: Vec::new(), hosts: MIRROR_HOSTS.iter().map(|s| s.to_string()).collect() }
    }

    /// The shipped default: [`DEFAULT_MIRRORS`].
    pub fn defaults() -> Self {
        Self::new(DEFAULT_MIRRORS.iter().copied())
    }

    /// A list of mirror prefixes, in the order they are tried. Each is trimmed of a trailing `/`;
    /// an entry that is not an `http(s)://` address is dropped (the settings refuse such a list
    /// before it gets here, and a mirror added by hand must not be able to make a URL unparsable).
    /// Duplicates are dropped, keeping the first.
    pub fn new(prefixes: impl IntoIterator<Item = impl Into<String>>) -> Self {
        let mut v: Vec<String> = Vec::new();
        for p in prefixes {
            let p = p.into();
            let p = p.trim().trim_end_matches('/').to_string();
            if !(p.starts_with("https://") || p.starts_with("http://")) || p.len() < 9 {
                continue;
            }
            if !v.contains(&p) {
                v.push(p);
            }
        }
        Self { prefixes: v, hosts: MIRROR_HOSTS.iter().map(|s| s.to_string()).collect() }
    }

    /// The list from `settings.json`'s `github_mirrors`. An empty setting is "no mirror", as it was
    /// before every asset used this list.
    pub fn from_settings(list: &[String]) -> Self {
        Self::new(list.iter().cloned())
    }

    /// [`EngineMirrors::from_settings`] for a loaded settings file, with `PLINTH_NO_MIRROR` honoured. The one call a
    /// caller in the app or the command line needs.
    pub fn of_settings(s: &plinth_runtime::settings::Settings) -> Self {
        Self::from_settings(&s.github_mirrors).honouring_no_mirror()
    }

    /// This list, or [`EngineMirrors::none`] when `PLINTH_NO_MIRROR` is set. The switch has always
    /// meant "ask the official address only" and keeps meaning exactly that.
    pub fn honouring_no_mirror(self) -> Self {
        if std::env::var_os("PLINTH_NO_MIRROR").is_some() {
            Self::none()
        } else {
            self
        }
    }

    /// This list, but also used for these hosts (a test's own server; also useful to an operator who
    /// runs a mirror in front of a host this list does not know).
    pub fn with_hosts(mut self, hosts: &[&str]) -> Self {
        for h in hosts {
            let h = h.trim().trim_end_matches('.').to_ascii_lowercase();
            if !h.is_empty() && !self.hosts.contains(&h) {
                self.hosts.push(h);
            }
        }
        self
    }

    pub fn prefixes(&self) -> &[String] {
        &self.prefixes
    }

    pub fn is_empty(&self) -> bool {
        self.prefixes.is_empty()
    }

    /// Whether a mirror is used for this URL's host.
    pub fn mirrors_host(&self, url: &str) -> bool {
        if self.prefixes.is_empty() {
            return false;
        }
        host_of(url).is_some_and(|h| self.hosts.iter().any(|m| *m == h))
    }

    /// The addresses to try for one official URL, in order: every mirror, then the official address.
    ///
    /// A URL that a mirror does not carry (see [`EngineMirrors::mirrors_host`]) gives the official
    /// address alone. A mirror the URL already starts with is left out, and the official address is
    /// always the last entry and appears once.
    pub fn candidates(&self, official: &str) -> Vec<String> {
        let mut v: Vec<String> = Vec::new();
        if self.mirrors_host(official) {
            for p in &self.prefixes {
                if official.starts_with(p.as_str()) {
                    continue;
                }
                let u = format!("{p}/{official}");
                if u != official && !v.contains(&u) {
                    v.push(u);
                }
            }
        }
        if !v.iter().any(|u| u == official) {
            v.push(official.to_string());
        }
        v
    }

    /// The same for a list of official URLs (one asset's files, or several), each in its own order.
    pub fn candidates_of<'a>(&self, official: impl IntoIterator<Item = &'a str>) -> Vec<String> {
        official.into_iter().flat_map(|u| self.candidates(u)).collect()
    }
}

impl From<&[String]> for EngineMirrors {
    fn from(list: &[String]) -> Self {
        Self::from_settings(list)
    }
}

impl From<Vec<String>> for EngineMirrors {
    fn from(list: Vec<String>) -> Self {
        Self::from_settings(&list)
    }
}

/// The lower-cased host of an `https://host/...` address, without a user info part and without a
/// port. `None` for anything that is not an absolute `http(s)` URL with a host.
pub fn host_of(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority.rsplit('@').next()?;
    if authority.starts_with('[') {
        // an IPv6 literal keeps its brackets and has no port we care about
        let end = authority.find(']')?;
        return Some(authority[..=end].to_ascii_lowercase());
    }
    let host = authority.split(':').next()?;
    (!host.is_empty()).then(|| host.trim_end_matches('.').to_ascii_lowercase())
}

/// A short name for a source in a message: the mirror's own host and the official host it carried,
/// so a person can tell three mirrors apart in one sentence.
pub fn source_label(url: &str) -> String {
    let nested = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .and_then(|r| r.split_once("/https://").map(|(m, o)| (m, format!("https://{o}"))).or_else(|| r.split_once("/http://").map(|(m, o)| (m, format!("http://{o}")))));
    match nested {
        Some((mirror, official)) => {
            let m = host_of(&format!("https://{mirror}")).unwrap_or_else(|| mirror.trim_end_matches('/').to_string());
            let o = host_of(&official).unwrap_or_else(|| official);
            format!("{m} ({o})")
        }
        None => host_of(url).unwrap_or_else(|| plinth_core::redact::url_for_message(url)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GH: &str = "https://github.com/Niko1221/Strata/releases/download/v0.2.29/strata.tar.gz";
    const CODELOAD: &str = "https://codeload.github.com/simplexai-labs/PolyStrata/zip/461eeedf";
    const RAW: &str = "https://raw.githubusercontent.com/Niko1221/Strata/f60fcb3/terminal/tools/make_profile.py";
    const NVIDIA: &str =
        "https://developer.download.nvidia.com/compute/cuda/redist/cuda_cudart/windows-x86_64/cuda_cudart-windows-x86_64-13.0.96-archive.zip";

    #[test]
    fn every_engine_host_gets_the_mirrors_in_order_and_the_official_address_last() {
        let m = EngineMirrors::new(["https://m1.example/", "https://m2.example"]);
        for official in [GH, CODELOAD, RAW, NVIDIA] {
            let c = m.candidates(official);
            assert_eq!(c, vec![format!("https://m1.example/{official}"), format!("https://m2.example/{official}"), official.to_string()], "{official}");
        }
    }

    #[test]
    fn a_host_the_mirror_does_not_carry_is_fetched_from_that_host() {
        let m = EngineMirrors::new(["https://m1.example"]);
        for official in [
            "https://huggingface.co/a/resolve/main/x.gguf",
            "https://hf-mirror.com/a/x.gguf",
            "http://127.0.0.1:9/local.zip",
            // a look-alike host is not github.com
            "https://github.com.evil.example/o/r/x.zip",
            "https://raw.githubusercontent.com.evil.example/o/r/x.py",
        ] {
            assert_eq!(m.candidates(official), vec![official.to_string()], "{official}");
        }
        // but a test (or an operator) may name its own hosts
        let t = EngineMirrors::new(["http://127.0.0.1:5/m"]).with_hosts(&["127.0.0.1"]);
        assert_eq!(t.candidates("http://127.0.0.1:9/local.zip"), vec!["http://127.0.0.1:5/m/http://127.0.0.1:9/local.zip".to_string(), "http://127.0.0.1:9/local.zip".to_string()]);
    }

    #[test]
    fn no_mirror_means_the_official_address_alone() {
        assert_eq!(EngineMirrors::none().candidates(GH), vec![GH.to_string()]);
        assert_eq!(EngineMirrors::from_settings(&[]).candidates(GH), vec![GH.to_string()]);
        assert!(EngineMirrors::from_settings(&[]).is_empty());
        // the shipped default is the settings default
        assert_eq!(EngineMirrors::defaults(), EngineMirrors::new(DEFAULT_MIRRORS.iter().copied()));
        assert_eq!(EngineMirrors::defaults().prefixes(), &["https://gh-proxy.com".to_string()]);
    }

    #[test]
    fn bad_entries_are_dropped_and_duplicates_are_kept_once() {
        let m = EngineMirrors::new(["https://m1.example/".to_string(), " https://m1.example ".to_string(), "m2.example".into(), "".into(), "ftp://m3".into()]);
        assert_eq!(m.prefixes(), &["https://m1.example".to_string()]);
        // a URL that already points at the mirror is not prefixed with it again
        assert_eq!(m.candidates("https://m1.example/https://github.com/o/r/x.zip"), vec!["https://m1.example/https://github.com/o/r/x.zip".to_string()]);
    }

    #[test]
    fn hosts_are_read_without_a_port_or_user_info() {
        assert_eq!(host_of("https://GitHub.com/o/r").as_deref(), Some("github.com"));
        assert_eq!(host_of("http://127.0.0.1:8080/x").as_deref(), Some("127.0.0.1"));
        assert_eq!(host_of("https://user:pw@github.com/x").as_deref(), Some("github.com"));
        assert_eq!(host_of("https://[::1]:8080/x").as_deref(), Some("[::1]"));
        assert_eq!(host_of("github.com/x"), None);
        assert_eq!(host_of("https:///x"), None);
    }

    #[test]
    fn a_source_is_named_by_its_mirror_and_the_host_it_carried() {
        assert_eq!(source_label(&format!("https://gh-proxy.com/{GH}")), "gh-proxy.com (github.com)");
        assert_eq!(source_label(GH), "github.com");
        assert_eq!(source_label(CODELOAD), "codeload.github.com");
    }
}
