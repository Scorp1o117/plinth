//! Where the expected size and SHA-256 of an engine file come from, and in which order.
//!
//! An engine update installs a build only when it knows what the bytes of every file must be. There are three sources,
//! strongest first, and the mirror that carries the bytes is never one of them:
//!
//! 1. **Plinth's own pins** (`ChecksumTrust::Pinned`, `crate::assets` and `llama_cpp::catalog`): as trusted as the
//!    binary.
//! 2. **The signed engine list** (`ChecksumTrust::SignedManifest`, [`crate::engine_manifest`]): the project's own
//!    minisign-signed list of verified versions and per-file SHA-256/size. Fetched through the mirrors, so it works
//!    where `api.github.com` does not. It is the source that makes an update possible on a blocked network.
//! 3. **`api.github.com` itself** (`ChecksumTrust::GithubOfficial`), asked directly with the user's token when there is
//!    one. Kept as an additional source, not the only one.
//!
//! A mirrored answer may say what the checksum is (`ChecksumTrust::MirrorOnly`), and one of the sources above may
//! agree with it, but a mirror's word alone never installs anything.
//!
//! **Disagreement.** When a stronger source says something else about a file than a weaker one already said — the
//! signed list against a pin or against a mirror's own answer, or `api.github.com` against a mirror — that is a
//! conflict: [`Verdict::Conflict`], and nothing is downloaded. It is never resolved in favour of one of them silently.

use crate::engine_manifest::{AssetEntry, Doc};
use crate::types::EngineId;

use super::other::TargetFile;
use super::ChecksumTrust;
use super::TargetAsset;

/// What the signed list says about one file of a target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// The list carries this file's SHA-256 and size.
    Take { sha256: String, size: u64 },
    /// The list contradicts what another source said about this file: nothing may be installed.
    Conflict(String),
    /// The list does not carry this file at all, so it changes nothing.
    NotListed,
}

/// Grades one file against the signed list.
///
/// `sha256`/`size`/`trust` are what the target has so far: a pin, a mirrored answer, or nothing. `entry` is what the
/// verified list says, when it lists the file.
pub fn decide(name: &str, sha256: Option<&str>, size: u64, trust: ChecksumTrust, entry: Option<&AssetEntry>) -> Verdict {
    let Some(entry) = entry else { return Verdict::NotListed };
    let listed_size = entry.size;
    let listed_sha = entry.sha256();
    let size_disagrees = size != 0 && size != listed_size;
    let disagreement = |current: Option<&str>| match trust {
        ChecksumTrust::MirrorOnly => Verdict::Conflict(format!(
            "The download mirror said {name} is {} bytes with SHA-256 {}, but the signed engine list says {listed_size} bytes with {listed_sha}. One of them is wrong about the same file, so nothing was downloaded.",
            size,
            current.unwrap_or("no checksum")
        )),
        ChecksumTrust::Pinned => Verdict::Conflict(format!(
            "The signed engine list gives {name} SHA-256 {listed_sha} ({listed_size} bytes), but Plinth has {} ({} bytes) pinned for it. Nothing was downloaded.",
            current.unwrap_or("no checksum"),
            size
        )),
        _ => Verdict::Conflict(format!(
            "The signed engine list gives {name} SHA-256 {listed_sha} ({listed_size} bytes), but {} says {} ({} bytes). Nothing was downloaded.",
            strength(trust),
            current.unwrap_or("no checksum"),
            size
        )),
    };
    // A checksum that came from anywhere is compared, never silently replaced: two sources disagreeing about the same
    // file is exactly the case in which nothing may be installed.
    match sha256 {
        Some(current) => {
            if current.to_ascii_lowercase() != listed_sha || size_disagrees {
                disagreement(Some(current))
            } else {
                Verdict::Take { sha256: listed_sha, size: listed_size }
            }
        }
        None => {
            if size_disagrees {
                Verdict::Conflict(format!("The signed engine list says {name} is {listed_size} bytes, but the download information says {size} bytes. Nothing was downloaded."))
            } else {
                Verdict::Take { sha256: listed_sha, size: listed_size }
            }
        }
    }
}

fn strength(t: ChecksumTrust) -> &'static str {
    match t {
        ChecksumTrust::Pinned => "Plinth's own pins",
        ChecksumTrust::SignedManifest => "the signed engine list",
        ChecksumTrust::GithubOfficial => "github.com",
        ChecksumTrust::MirrorOnly => "the download mirror",
        ChecksumTrust::Missing => "nothing",
    }
}

/// Applies the verified list to one engine's llama.cpp target. `Ok` is how many files it covered.
///
/// A file that something trusted already vouched for — a pin, or `api.github.com` when it answered — is left exactly as
/// it is: the list is used where nothing stronger has spoken, never as a tie-breaker between two trusted sources (a
/// release file that was replaced upstream must not block an update for everyone).
pub fn apply_to_assets(assets: &mut [TargetAsset], engine: EngineId, doc: &Doc) -> Result<usize, String> {
    let mut covered = 0;
    for a in assets.iter_mut().filter(|a| !a.trust.is_trusted()) {
        match decide(&a.name, a.sha256.as_deref(), a.size, a.trust, doc.asset(engine, &a.name).map(|(_, e)| e)) {
            Verdict::NotListed => {}
            Verdict::Conflict(why) => {
                a.trust = ChecksumTrust::Missing;
                a.conflict = Some(why);
            }
            Verdict::Take { sha256, size } => {
                a.sha256 = Some(sha256);
                a.size = size;
                // a pin stays a pin (the two are equally strong and the pin is the stricter record); everything else
                // is now vouched for by the signed list
                if a.trust != ChecksumTrust::Pinned {
                    a.trust = ChecksumTrust::SignedManifest;
                }
                a.conflict = None;
                covered += 1;
            }
        }
    }
    Ok(covered)
}

/// [`apply_to_assets`] for one of the other three engines.
pub fn apply_to_files(files: &mut [TargetFile], engine: EngineId, doc: &Doc) -> Result<usize, String> {
    let mut covered = 0;
    for f in files.iter_mut().filter(|f| !f.trust.is_trusted()) {
        match decide(&f.name, f.sha256.as_deref(), f.size, f.trust, doc.asset(engine, &f.name).map(|(_, e)| e)) {
            Verdict::NotListed => {}
            Verdict::Conflict(why) => {
                f.trust = ChecksumTrust::Missing;
                return Err(why);
            }
            Verdict::Take { sha256, size } => {
                f.sha256 = Some(sha256);
                f.size = size;
                if f.trust != ChecksumTrust::Pinned {
                    f.trust = ChecksumTrust::SignedManifest;
                }
                covered += 1;
            }
        }
    }
    Ok(covered)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry() -> AssetEntry {
        AssetEntry { name: "x.zip".into(), size: 10, sha256: "ab".repeat(32) }
    }

    #[test]
    fn the_signed_list_supplies_a_checksum_when_nothing_stronger_has_one() {
        let (e, sha) = (entry(), entry().sha256());
        assert_eq!(decide("x.zip", None, 0, ChecksumTrust::Missing, Some(&e)), Verdict::Take { sha256: sha.clone(), size: 10 });
        // a size from a mirrored answer that agrees is replaced by the signed pair
        assert_eq!(decide("x.zip", None, 10, ChecksumTrust::MirrorOnly, Some(&e)), Verdict::Take { sha256: sha.clone(), size: 10 });
        // a mirrored checksum that agrees is upgraded, not doubted
        assert_eq!(decide("x.zip", Some(&"ab".repeat(32)), 10, ChecksumTrust::MirrorOnly, Some(&e)), Verdict::Take { sha256: sha.clone(), size: 10 });
        // a file the list does not carry is left exactly as it was
        assert_eq!(decide("y.zip", None, 0, ChecksumTrust::Missing, None), Verdict::NotListed);
    }

    #[test]
    fn a_file_something_trusted_already_vouched_for_is_left_exactly_as_it_is() {
        let mut assets = vec![
            // a pin that says something else: the appliers never ask the list about it
            TargetAsset { name: "x.zip".into(), url: String::new(), size: 10, sha256: Some("cd".repeat(32)), trust: ChecksumTrust::Pinned, conflict: None },
            // api.github.com answered: also left alone
            TargetAsset { name: "y.zip".into(), url: String::new(), size: 10, sha256: Some("ef".repeat(32)), trust: ChecksumTrust::GithubOfficial, conflict: None },
        ];
        let doc = Doc {
            schema: crate::engine_manifest::SCHEMA,
            sequence: 1,
            generated_at: String::new(),
            expires_at: None,
            next_keys: vec![],
            engines: [(
                "llama_cpp".to_string(),
                crate::engine_manifest::EngineSection {
                    versions: vec![crate::engine_manifest::VersionSection {
                        version: "b1".into(),
                        release: None,
                        assets: vec![
                            AssetEntry { name: "x.zip".into(), size: 10, sha256: "ab".repeat(32) },
                            AssetEntry { name: "y.zip".into(), size: 10, sha256: "ab".repeat(32) },
                        ],
                    }],
                },
            )]
            .into_iter()
            .collect(),
        };
        assert_eq!(apply_to_assets(&mut assets, EngineId::LlamaCpp, &doc).unwrap(), 0);
        assert_eq!(assets[0].trust, ChecksumTrust::Pinned);
        assert_eq!(assets[0].sha256.as_deref(), Some("cd".repeat(32).as_str()));
        assert!(assets[0].conflict.is_none());
        assert_eq!(assets[1].trust, ChecksumTrust::GithubOfficial);
        assert_eq!(assets[1].sha256.as_deref(), Some("ef".repeat(32).as_str()));
    }

    #[test]
    fn a_disagreement_with_another_source_is_a_conflict_and_never_silently_resolved() {
        let e = entry();
        // a pin that says something else
        assert!(matches!(decide("x.zip", Some(&"cd".repeat(32)), 10, ChecksumTrust::Pinned, Some(&e)), Verdict::Conflict(m) if m.contains("pinned")));
        // a mirror's own answer for the same file
        assert!(matches!(decide("x.zip", Some(&"cd".repeat(32)), 10, ChecksumTrust::MirrorOnly, Some(&e)), Verdict::Conflict(m) if m.contains("mirror")));
        // a size only
        assert!(matches!(decide("x.zip", None, 11, ChecksumTrust::Missing, Some(&e)), Verdict::Conflict(m) if m.contains("11 bytes") && m.contains("10 bytes")));
        // github.com itself disagreeing with the list
        assert!(matches!(decide("x.zip", Some(&"cd".repeat(32)), 10, ChecksumTrust::GithubOfficial, Some(&e)), Verdict::Conflict(_)));
    }
}
