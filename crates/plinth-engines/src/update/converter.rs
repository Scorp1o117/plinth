//! Bind Basalt's source-only converter to the release tag. GitHub publishes no SHA-256
//! for auto-generated archives. Authenticate every extracted blob against the official
//! Git tree before deriving the SHA-256 used by the regular download and reuse paths.
use super::{
    github::GhRelease, other::TargetFile, ChecksumTrust, Error, Result, Updater, BASALT_REPO,
};
use serde::Deserialize;
use sha1::{Digest, Sha1};
use std::{
    collections::{HashMap, HashSet},
    io::{Cursor, Read},
};

pub(super) fn valid_tag(tag: &str) -> bool {
    tag.strip_prefix('v').is_some_and(|v| {
        v.split('.').count() == 3
            && v.split('.')
                .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    })
}

#[derive(Deserialize)]
struct Tree {
    truncated: bool,
    tree: Vec<Blob>,
}
#[derive(Deserialize)]
struct Blob {
    path: String,
    sha: String,
    mode: String,
}

fn verify(tree: Tree, bytes: &[u8]) -> Option<()> {
    if tree.truncated {
        return None;
    }
    let files: HashMap<_, _> = tree
        .tree
        .into_iter()
        .filter(|b| matches!(b.mode.as_str(), "100644" | "100755"))
        .filter(|b| {
            crate::install::basalt_071_converter_entry(&format!("src/{}", b.path)).is_some()
        })
        .map(|b| (b.path, b.sha))
        .collect();
    let mut seen = HashSet::new();
    let mut destinations = HashSet::new();
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).ok()?;
    let mut remaining = 64u64 << 20;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).ok()?;
        if entry.is_dir() {
            continue;
        }
        let Some(dest) = crate::install::basalt_071_converter_entry(&entry.name().ok()?) else {
            continue;
        };
        let path = entry.name().ok()?.split_once('/')?.1.to_string();
        let expected = files.get(&path)?;
        if !seen.insert(path) || !destinations.insert(dest) || !entry.is_file() {
            return None;
        }
        remaining = remaining.checked_sub(entry.size())?;
        let mut hash = Sha1::new();
        hash.update(format!("blob {}\0", entry.size()));
        let mut data = Vec::new();
        let len = entry.size();
        if entry.by_ref().take(len + 1).read_to_end(&mut data).ok()? as u64 != len {
            return None;
        }
        hash.update(&data);
        if &hex::encode(hash.finalize()) != expected {
            return None;
        }
    }
    let required = crate::basalt::CONVERTER_FILES
        .into_iter()
        .chain([crate::basalt::mtp::DRAFT_VOCAB_TXT]);
    (seen.len() == files.len()
        && required
            .into_iter()
            .all(|f| destinations.contains(&std::path::Path::new("converter").join(f))))
    .then_some(())
}

impl Updater {
    pub(super) fn converter_for(&self, rel: &GhRelease, official: bool) -> Result<TargetFile> {
        let tag = &rel.tag_name;
        let name = format!("basalt-{tag}-source.zip");
        if let Some(pin) = self.basalt_converter_pin(tag) {
            return Ok(TargetFile {
                name: pin.name.into(),
                url: pin.url.into(),
                size: pin.size,
                sha256: Some(pin.sha256.into()),
                trust: ChecksumTrust::Pinned,
            });
        }
        if official {
            if let Some(a) = rel
                .assets
                .iter()
                .find(|a| a.name == name && a.size > 0 && a.sha256().is_some())
            {
                return Ok(TargetFile {
                    name,
                    url: if a
                        .browser_download_url
                        .starts_with(&format!("{}/", self.gh.web))
                    {
                        a.browser_download_url.clone()
                    } else {
                        format!(
                            "{}/{BASALT_REPO}/releases/download/{tag}/{}",
                            self.gh.web, a.name
                        )
                    },
                    size: a.size,
                    sha256: a.sha256(),
                    trust: ChecksumTrust::GithubOfficial,
                });
            }
        }
        let url = format!("https://codeload.github.com/{BASALT_REPO}/zip/refs/tags/{tag}");
        let signed = self.signed_manifest();
        if signed.stops_the_walk() {
            return Err(Error::Unsupported(signed.summary()));
        }
        if let Some(doc) = signed.doc {
            if let Some(v) = doc
                .versions(super::EngineId::Basalt)
                .iter()
                .find(|v| &v.version == tag && v.release.as_ref().is_none_or(|r| r == tag))
            {
                if let Some(a) = v.assets.iter().find(|a| a.name == name && a.size > 0) {
                    return Ok(TargetFile {
                        name,
                        url,
                        size: a.size,
                        sha256: Some(a.sha256()),
                        trust: ChecksumTrust::SignedManifest,
                    });
                }
            }
        }
        if let Some(file) = self
            .converter_cache
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .filter(|file| file.url == url)
        {
            return Ok(file.clone());
        }
        let missing = || {
            Error::Unsupported(format!(
                "Basalt {tag}: cannot verify the converter against GitHub's complete tag tree."
            ))
        };
        let body = self
            .gh
            .official_get(&format!("/repos/{BASALT_REPO}/git/trees/{tag}?recursive=1"))
            .ok_or_else(missing)?;
        let tree = serde_json::from_str(&body).map_err(|_| missing())?;
        let bytes = self.gh.source_zip(url.clone()).ok_or_else(missing)?;
        verify(tree, &bytes).ok_or_else(missing)?;
        let file = TargetFile {
            name,
            url,
            size: bytes.len() as u64,
            sha256: Some(hex::encode(sha2::Sha256::digest(&bytes))),
            trust: ChecksumTrust::GithubOfficial,
        };
        *self
            .converter_cache
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some(file.clone());
        Ok(file)
    }
}

#[test]
#[ignore = "requires a local official Git tree and its corresponding source ZIP"]
fn verify_official_source() {
    let tree = std::fs::read(std::env::var("PLINTH_PROBE_TREE").unwrap()).unwrap();
    let zip = std::fs::read(std::env::var("PLINTH_PROBE_ZIP").unwrap()).unwrap();
    verify(serde_json::from_slice(&tree).unwrap(), &zip)
        .expect("release source did not match official Git tree");
    let mut tampered: Tree = serde_json::from_slice(&tree).unwrap();
    tampered
        .tree
        .iter_mut()
        .find(|b| b.path == "tools/convert/convert.py")
        .unwrap()
        .sha
        .clear();
    assert!(verify(tampered, &zip).is_none());
}
