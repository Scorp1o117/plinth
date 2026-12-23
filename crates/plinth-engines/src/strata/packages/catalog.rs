use super::*;
use std::collections::{HashMap, HashSet};

const ORIGIN: &str = "https://github.com/Niko1221/Strata/releases/download/";
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Feed {
    Main,
    LinuxArm64,
}
impl Feed {
    pub fn name(self) -> &'static str {
        match self {
            Self::Main => "strata-feed.json",
            Self::LinuxArm64 => "strata-feed-linux-aarch64.json",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Producer {
    pub tag: String,
    pub name: String,
    pub url: String,
    pub size: u64,
    pub sha256: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Asset {
    pub key: Key,
    pub source: Producer,
    pub min_runtime: Option<ComponentVersion>,
    pub feed: Feed,
    pub release: String,
    pub sequence: u64,
    pub feed_sha256: String,
    pub archs: Vec<String>,
}
impl Asset {
    /// Compare against the host's authoritative producer-release metadata.
    /// This check cannot establish trust in either argument by itself.
    pub fn check_producer(&self, actual: &Producer, prerelease: bool) -> Result<()> {
        require(
            !prerelease && self.source == *actual,
            "asset disagrees with stable producer release",
        )
    }
    pub fn updates(&self, current: &Key) -> bool {
        if self.key.track != current.track || self.key == *current {
            return false;
        }
        self.version_order(current).is_some_and(|o| !o.is_lt())
    }
    pub(super) fn version_order(&self, current: &Key) -> Option<std::cmp::Ordering> {
        match self.key.track.kind {
            Kind::Drafter { .. } => Some(
                self.key.version.parse::<u64>().ok()?.cmp(&current.version.parse().ok()?),
            ),
            _ => component_order(&self.key.version, &current.version),
        }
    }
}

#[derive(Deserialize)]
struct Document {
    feed: String,
    channel: String,
    schema_version: u32,
    sequence: u64,
    #[serde(default)]
    control: Option<Section>,
    engine: Section,
    shape_engines: Section,
    dsv41: Section,
    drafters: Section,
}
#[derive(Deserialize)]
struct Section {
    version: Option<String>,
    packages: Vec<Row>,
}
#[derive(Deserialize)]
struct Row {
    shape: Option<String>,
    platform: Option<String>,
    backend: Option<String>,
    backends: Option<Vec<String>>,
    #[serde(default)]
    variant: String,
    build_id: Option<String>,
    manifest_sha256: Option<String>,
    name: Option<String>,
    base: Option<String>,
    version: Option<String>,
    url: String,
    size: u64,
    sha256: String,
    min_runtime: Option<ComponentVersion>,
    format: Option<String>,
    entry: Option<String>,
    #[serde(default)]
    archs: Vec<String>,
}
fn stable(tag: &str) -> bool {
    producer_version(tag).is_some()
}
pub(super) fn producer_version(tag: &str) -> Option<semver::Version> {
    tag.strip_prefix('v')
        .and_then(|v| semver::Version::parse(v).ok())
        .filter(|v| v.pre.is_empty() && v.build.is_empty())
}

/// Decode an already fetched feed. Return every applicable version, including
/// historical releases. The caller retains the existing feed/signature checks,
/// anti-replay watermarks (per feed), producer checks and mirror restrictions.
pub fn catalog(feed: Feed, release: &str, bytes: &[u8]) -> Result<Vec<Asset>> {
    let d: Document = serde_json::from_slice(bytes)?;
    require(
        stable(release)
            && d.schema_version == 1
            && d.feed == "strata-updates"
            && d.channel == "stable"
            && d.sequence > 0,
        "invalid stable feed",
    )?;
    let mut out = vec![];
    let mut keys = HashSet::new();
    let mut sources = HashMap::new();
    let feed_sha256 = hash(bytes);
    for (section, group) in [
        ("engine", Some(d.engine)),
        ("shapes", Some(d.shape_engines)),
        ("dsv41", Some(d.dsv41)),
        ("drafters", Some(d.drafters)),
        ("control", d.control),
    ] {
        let Some(group) = group else { continue };
        for row in group.packages {
            let kind = match section {
                "engine" => Kind::Engine,
                "dsv41" => Kind::Dsv41,
                "control" => Kind::Control,
                "shapes" => {
                    let shape = row.shape.as_deref().unwrap_or_default();
                    if shape.is_empty() {
                        return Err(invalid("missing component shape"));
                    }
                    match Kind::shape(shape) {
                        Ok(kind) => kind,
                        // Upstream may add a component shape this build does not install (v0.2.38 added
                        // `glimmer`). Those rows are never selected here; skipping them must not hide
                        // or alter the strictly validated rows of the shapes this build does know.
                        Err(_) => continue,
                    }
                }
                _ => Kind::Drafter {
                    name: row.name.ok_or_else(|| invalid("missing pack name"))?,
                    base: row.base.ok_or_else(|| invalid("missing revision"))?,
                },
            };
            require(
                (section == "shapes") == row.shape.is_some(),
                "package in wrong section",
            )?;
            let mut backends = match (&kind, row.backend, row.backends) {
                (Kind::Drafter { .. }, None, Some(b)) => b,
                (Kind::Control, None, None) => vec![],
                (k, Some(b), None) if k.executable() => vec![b],
                _ => return Err(invalid("inconsistent backends")),
            };
            backends.sort();
            let track = Track {
                kind,
                platform: row.platform,
                backends,
                variant: row.variant,
            };
            track.check()?;
            let engine = track.kind.executable();
            let version = if track.kind == Kind::Control {
                group.version.clone()
            } else {
                row.version
            }
            .ok_or_else(|| invalid("missing component version"))?;
            let fingerprint = if engine {
                row.manifest_sha256
                    .ok_or_else(|| invalid("missing manifest digest"))?
            } else {
                row.sha256.clone()
            };
            let build_id = if engine {
                row.build_id.ok_or_else(|| invalid("missing build id"))?
            } else {
                row.sha256.clone()
            };
            let key = Key {
                track,
                version,
                build_id,
                fingerprint,
            };
            key.check()?;
            require(
                row.size > 0 && digest(&row.sha256) && keys.insert(key.clone()),
                "invalid or duplicate asset",
            )?;
            let t = &key.track;
            let name = if let Kind::Drafter { name, .. } = &t.kind {
                name.clone()
            } else {
                let p = t.platform.as_deref().unwrap();
                require(
                    (feed == Feed::LinuxArm64) == (p == "linux-aarch64"),
                    "wrong feed platform",
                )?;
                let format = if !engine && p.starts_with("windows") {
                    "zip"
                } else {
                    "tar.gz"
                };
                require(
                    row.format.as_deref() == Some(format),
                    "incorrect archive format",
                )?;
                let mut n = format!("{}-{}-{p}", t.kind.stem(), key.version);
                if engine {
                    require(
                        !row.archs.is_empty() && row.archs.iter().all(|s| !s.is_empty()),
                        "missing architectures",
                    )?;
                    n.push_str(&format!("-{}", t.backends[0]));
                    if !t.variant.is_empty() {
                        n.push_str(&format!("-{}", t.variant));
                    }
                } else {
                    require(
                        row.entry.as_deref() == Some("strata.py"),
                        "unexpected Control entry",
                    )?;
                }
                format!("{n}.{format}")
            };
            let (tag, file) = if let Some(path) = row.url.strip_prefix(ORIGIN) {
                path.split_once('/')
                    .ok_or_else(|| invalid("malformed producer URL"))?
            } else {
                (release, row.url.as_str())
            };
            require(
                stable(tag) && file == name && inspect::leaf(&name),
                "wrong producer URL or asset name",
            )?;
            let source = Producer {
                tag: tag.into(),
                url: format!("{ORIGIN}{tag}/{name}"),
                name,
                size: row.size,
                sha256: row.sha256,
            };
            require(
                sources.insert(source.url.clone(), source.clone()).is_none(),
                "duplicate asset URL",
            )?;
            out.push(Asset {
                key,
                source,
                min_runtime: row.min_runtime,
                feed,
                release: release.into(),
                sequence: d.sequence,
                feed_sha256: feed_sha256.clone(),
                archs: row.archs,
            });
        }
    }
    Ok(out)
}
