//! Opt-in package inventory for the single Strata adapter. Nothing here probes
//! hardware, chooses a model, fetches an archive or runs an executable.
//! Feed rows are descriptive. Only the host can authorize a verified release.
mod catalog;
mod inspect;
mod store;

pub use catalog::{catalog, Asset, Feed, Producer};
pub use inspect::{inspect, inspect_drafter, scan, scan_components, Candidate, FileEntry, Scan};
pub(crate) use inspect::manifest_aliases;
pub use store::{Activation, BlockedReference, Installed, Inventory, Policy, State, Store, BLOCKED_REFERENCE_REASON};
#[cfg(test)]
pub(crate) use store::{clear_after_publish_rename_hook, set_after_publish_rename_hook};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{io, path::PathBuf};

pub type Result<T> = io::Result<T>;
fn invalid(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}
fn require(ok: bool, msg: &str) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(invalid(msg))
    }
}
fn hash(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}
fn digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Engine,
    Q4Lite,
    Hy4,
    Inkling2,
    Ling32,
    Nemochonk,
    Dsv41,
    /// File name and base revision are part of the track. A drafter is data.
    Drafter {
        name: String,
        base: String,
    },
    Control,
}

impl Kind {
    fn shape(shape: &str) -> Result<Self> {
        Ok(match shape {
            "q4_lite" => Self::Q4Lite,
            "hy4" => Self::Hy4,
            "inkling2" => Self::Inkling2,
            "ling32" => Self::Ling32,
            "nemochonk" => Self::Nemochonk,
            _ => return Err(invalid(format!("unknown component shape {shape:?}"))),
        })
    }
    fn stem(&self) -> &'static str {
        match self {
            Self::Engine => "strata-engine",
            Self::Q4Lite => "strata-q4-lite",
            Self::Hy4 => "strata-hy4",
            Self::Inkling2 => "strata-inkling",
            Self::Ling32 => "strata-ling32",
            Self::Nemochonk => "strata-nemochonk",
            Self::Dsv41 => "strata-dsv41",
            Self::Drafter { .. } => "drafter",
            Self::Control => "strata-control",
        }
    }
    pub fn executable(&self) -> bool {
        !matches!(self, Self::Control | Self::Drafter { .. })
    }
}

/// Strata also ships numeric revisions such as 0.1.75.2. Keep the spelling
/// in metadata and identity. Release tags still have their own stable grammar.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct ComponentVersion(String);

impl TryFrom<String> for ComponentVersion {
    type Error = io::Error;

    fn try_from(value: String) -> Result<Self> {
        component_parts(&value)?;
        Ok(Self(value))
    }
}

impl ComponentVersion {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn component_parts(s: &str) -> Result<semver::Version> {
    if let Ok(v) = semver::Version::parse(s) {
        return Ok(v);
    }
    let bad = || invalid("invalid component version");
    let (base, rev) = s.rsplit_once('.').ok_or_else(bad)?;
    let v = semver::Version::parse(base).map_err(|_| bad())?;
    require(
        v.pre.is_empty()
            && v.build.is_empty()
            && rev.bytes().all(|c| c.is_ascii_digit())
            && (rev == "0" || !rev.starts_with('0'))
            && rev.parse::<u64>().is_ok(),
        "invalid component version",
    )?;
    Ok(v)
}

/// Orders two Strata component versions: semantic precedence for prereleases and
/// the existing four-part numeric revision order. Returns `None` when either
/// version is not a valid comparable component version.
pub fn component_order(a: &str, b: &str) -> Option<std::cmp::Ordering> {
    let x = component_parts(a).ok()?;
    let y = component_parts(b).ok()?;
    // compare_versions zero-pads missing numeric segments. Validate first:
    // its permissive number extraction is not a safe input grammar.
    if x.pre.is_empty() && y.pre.is_empty() {
        fn core(s: &str) -> &str {
            s.split_once('+').map_or(s, |(v, _)| v)
        }
        crate::update::issues::compare_versions(core(a), core(b))
    } else {
        Some(x.cmp_precedence(&y))
    }
}

/// Raw backend and variant stay separate, e.g. hip/strix and hip/rdna3.
/// A multi-backend pack has one sorted set and no invented host platform.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Track {
    pub kind: Kind,
    pub platform: Option<String>,
    pub backends: Vec<String>,
    pub variant: String,
}
impl Track {
    fn id(&self) -> String {
        hash(&serde_json::to_vec(self).expect("scalar track"))
    }
    fn check(&self) -> Result<()> {
        require(
            self.variant.len() <= 128
                && self
                    .variant
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
            "invalid variant",
        )?;
        require(
            self.backends.windows(2).all(|b| b[0] < b[1])
                && self
                    .backends
                    .iter()
                    .all(|b| matches!(b.as_str(), "cuda" | "hip" | "sycl" | "metal")),
            "invalid backend set",
        )?;
        if let Kind::Drafter { name, base } = &self.kind {
            return require(
                self.platform.is_none()
                    && self.variant.is_empty()
                    && !self.backends.is_empty()
                    && inspect::leaf(name)
                    && name.ends_with(".pack")
                    && !base.is_empty(),
                "invalid drafter",
            );
        }
        let p = self
            .platform
            .as_deref()
            .ok_or_else(|| invalid("missing platform"))?;
        require(
            matches!(
                p,
                "linux-x86_64" | "windows-x86_64" | "linux-aarch64" | "macos-arm64"
            ),
            "unsupported platform",
        )?;
        if self.kind == Kind::Control {
            return require(
                self.backends.is_empty() && self.variant.is_empty(),
                "invalid Control backend",
            );
        }
        require(self.backends.len() == 1, "one backend required")?;
        let b = self.backends[0].as_str();
        require(
            (p == "macos-arm64") == (b == "metal") && (p != "linux-aarch64" || b == "cuda"),
            "backend/platform mismatch",
        )?;
        require(
            b != "cuda" || matches!(self.variant.as_str(), "cuda12" | "cuda13"),
            "ambiguous CUDA variant",
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Key {
    pub track: Track,
    pub version: String,
    pub build_id: String,
    /// SHA-256 of engine-component.json, or the asset for pack/Control.
    pub fingerprint: String,
}
impl Key {
    pub fn directory(&self) -> String {
        format!(
            "{}--{}",
            self.track.kind.stem(),
            hash(&serde_json::to_vec(self).expect("scalar key"))
        )
    }
    fn check(&self) -> Result<()> {
        self.track.check()?;
        require(
            digest(&self.fingerprint)
                && !self.build_id.trim().is_empty()
                && self.build_id.len() <= 256,
            "invalid build identity",
        )?;
        if matches!(self.track.kind, Kind::Drafter { .. }) {
            require(self.version.parse::<u64>().is_ok(), "invalid pack version")
        } else {
            component_parts(&self.version)?;
            Ok(())
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice<'a> {
    Missing,
    Selected(&'a Installed),
    Ambiguous(Vec<&'a Installed>),
}

/// Any explicitly supplied key or path is binding. Otherwise resolve the old
/// version/backend selector without silently picking a shape or a variant.
///
/// This low-level helper only sees already-inspected rows. When a caller has an [`Inventory`],
/// use [`Inventory::choose`] instead so library-external references reported in `blocked` cannot be
/// silently skipped or cause a mixed selection to fall back to another package.
pub fn choose<'a>(
    rows: &'a [Installed],
    exact: Option<&Key>,
    path: Option<&std::path::Path>,
    legacy: Option<(&str, &str)>,
) -> Choice<'a> {
    let found: Vec<_> = rows
        .iter()
        .filter(|r| {
            let key = &r.key;
            exact.is_none_or(|k| k == key)
                && path.is_none_or(|p| p == r.root)
                && (exact.is_some()
                    || path.is_some()
                    || legacy.is_none_or(|(version, backend)| {
                        key.version == version && r.aliases.iter().any(|b| b == backend)
                    }))
        })
        .collect();
    match found.as_slice() {
        [] => Choice::Missing,
        [one] => Choice::Selected(one),
        _ => Choice::Ambiguous(found),
    }
}

#[cfg(test)]
pub(crate) mod tests;
