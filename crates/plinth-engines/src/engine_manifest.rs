//! The signed engine manifest: the list of engine versions and per-file SHA-256/size Plinth trusts when GitHub's own
//! API cannot be reached.
//!
//! **Why.** Until now the checksum of a new engine build came from Plinth's compiled-in pins or from `api.github.com`
//! itself, and a mirror was only a byte carrier (`ChecksumTrust::MirrorOnly` was never installed). A mainland network
//! without a proxy reaches neither, so every engine update ended in "can't verify" while the bytes could be fetched
//! perfectly well. The fix is not to trust mirrors: it is to ship a pin channel of our own.
//!
//! **What.** One JSON document, published as a release asset, signed with a minisign key whose public half is compiled
//! into Plinth ([`PINNED_KEYS`]). For every engine version Plinth has verified it lists each file by name with its
//! exact byte size and SHA-256. Plinth verifies the signature **before** it reads one field of it, matches a file by
//! name only, and then treats that checksum as `ChecksumTrust::SignedManifest` — exactly as safe as a pin, because it
//! is signed by the same project. The document is fetched through [`crate::mirrors::EngineMirrors`] like every other
//! engine file, so a mainland user can get it while `github.com` is blocked.
//!
//! **Rules** (all of them tested, see the module's tests):
//!
//! * *Trust.* A document is used only when its signature verifies with a key Plinth trusts. Anything else — a changed
//!   byte, a document signed by another key — is [`Problem::Signature`], which **stops the walk**: Plinth does not go
//!   on to the next source and does not fall back to `api.github.com`. A document that cannot be fetched or read, an
//!   unknown schema, an expired or replayed document only means "this source has nothing": the next mirror, then
//!   `api.github.com`, is still asked.
//! * *Rotation.* A verified document may name further keys in `next_keys`. They are added to the trusted set only
//!   because a trusted key signed the document that names them, and the set lives in
//!   `<library>/cache/engines/manifest-trust.json`, so the next document can be signed by the new key. Nothing else
//!   ever adds a key; the compiled-in keys are never dropped.
//! * *Replay.* The highest accepted `sequence` is remembered. A document whose `sequence` is lower is
//!   [`Problem::Replay`] and is not used (an old list could re-offer a build that was withdrawn, or a checksum that a
//!   later one corrected).
//! * *Expiry.* `expires_at` (RFC 3339) in the past is [`Problem::Expired`]: a signature proves who wrote a list, not
//!   that its file list is still what the project publishes today.
//! * *Downgrade.* The manifest can describe any version, so it cannot by itself move an engine backwards: the update
//!   path already refuses a build that is not newer than the installed one ([`crate::update::Updater::check`] and
//!   `update`), for llama.cpp and for the other three engines alike. A manifest that lists an older version changes
//!   nothing; only the compiled-in pins and the documented "install the pinned build" path can install one.
//! * *Disagreement.* A file whose manifest size or checksum contradicts a pin, or a checksum a mirror itself published,
//!   is a conflict and nothing is downloaded (the same rule the `api.github.com` cross-check already had).
//!
//! See `docs/engine-manifest.md` for the document, how to build and sign one, and what is left to publish.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use plinth_core::appupdate::trust::{verify_detached, ManifestKey, SignatureError};
use serde::{Deserialize, Serialize};

use crate::library::Library;
use crate::types::EngineId;

/// The document version this build understands.
pub const SCHEMA: u32 = 1;

/// Where the signed list lives: a release asset of Plinth's own repository, so it is a file like any engine asset and
/// the mirrors that carry the engines carry it too. `engine-manifest` is the tag it is published under; the file is
/// replaced in place (with a higher `sequence`) when a new engine version is verified.
pub const ASSET_PATH: &str = "Scorp1o117/plinth/releases/download/engine-manifest/engine-manifest.json";

/// The list is tried at the official address first and then through each configured engine mirror (see
/// [`crate::mirrors::EngineMirrors`]), and `<url>.minisig` carries the signature from that same source.
///
/// `web` is the GitHub web base of the client, so a test server (and an operator who mirrors the whole repository) gets
/// the same path on its own address, never `github.com` behind its back.
pub fn urls(web: &str) -> Vec<String> {
    vec![format!("{}/{}", web.trim_end_matches('/'), ASSET_PATH)]
}

/// The minisign public keys compiled into Plinth, as the 42-byte base64 form (`Ed`/`ED` + a key id + the Ed25519 key) —
/// the same key scheme, and the same verifier, as the app's own signed update channel
/// ([`plinth_core::appupdate::trust`]). The difference is the document and the rules around it, not the signature.
///
/// **The release key.** Key id `A7C4E2D19B6F3058`, made on the release machine by `scripts/engine-manifest.mjs
/// gen-key --id A7C4E2D19B6F3058`; its private half stays in `D:\Workspace\plinth\secrets\engine-manifest.key` and
/// never enters the repository. It signs the published `engine-manifest.json` (release tag `engine-manifest`).
///
/// **The fixtures keep their own key.** `crates/plinth-engines/tests/fixtures/engine-manifest` is signed with test key
/// `8B4C0D1E2F3A4B5C` (`keys/test-key-a.pub`, committed with its private half), and the tests check their documents
/// against the fixture key (`FIXTURE_TEST_KEY` in the tests), never against this key: production and test keys must
/// not be the same key, or a committed test key could sign a document a released Plinth would accept. See
/// `docs/engine-manifest.md`.
pub const PINNED_KEYS: &[&str] = &["RUSnxOLRm28wWMn0N9dgwBXgxs//sdqOzSuCDmqf7ImXRrPX2viZckHz"];

/// The cache file the accepted `sequence` and the adopted keys live in, under `<library>/cache/engines/`.
const TRUST_FILE: &str = "manifest-trust.json";

// ---- the document ------------------------------------------------------------------------------

/// One engine version Plinth has verified, and the files of it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VersionSection {
    /// The engine version (`b12971`, `0.1.77`, `v0.7.1`).
    pub version: String,
    /// The upstream release it belongs to, when it is not the version itself.
    #[serde(default)]
    pub release: Option<String>,
    #[serde(default)]
    pub assets: Vec<AssetEntry>,
}

/// One file of a version: its name, exact byte size and SHA-256.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetEntry {
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

impl AssetEntry {
    /// The SHA-256 in the lower-case hex Plinth compares.
    pub fn sha256(&self) -> String {
        self.sha256.to_ascii_lowercase()
    }
}

/// The versions of one engine.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EngineSection {
    #[serde(default)]
    pub versions: Vec<VersionSection>,
}

/// A public key a verified document offers for future documents (rotation).
///
/// The same shape as the app's [`plinth_core::appupdate::trust::ManifestKey`]: `key` is the 42-byte base64 minisign
/// public key, `id` its key id (upper-case hex, for a message). The id is checked against the key's own bytes when the
/// document is read, never taken on the document's word.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NextKey {
    /// The key id, as minisign prints it (upper-case hex, 16 characters).
    #[serde(default)]
    pub id: String,
    /// The 42-byte base64 form (the same shape as [`PINNED_KEYS`]).
    pub key: String,
}

/// The signed document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Doc {
    pub schema: u32,
    /// Counts up with every publication of the document (see the replay rule in the module docs).
    #[serde(default)]
    pub sequence: u64,
    #[serde(default)]
    pub generated_at: String,
    /// RFC 3339; absent means the document does not expire by itself.
    #[serde(default)]
    pub expires_at: Option<String>,
    /// Keys trusted for later documents once this one verified.
    #[serde(default)]
    pub next_keys: Vec<NextKey>,
    #[serde(default)]
    pub engines: BTreeMap<String, EngineSection>,
}

impl Doc {
    /// Reads a document: the schema Plinth knows, valid engine names, valid checksums, and no file listed twice with
    /// two different checksums (that would make "which one is right?" undecidable).
    pub fn parse(bytes: &[u8]) -> Result<Doc, Problem> {
        let doc: Doc = serde_json::from_slice(bytes).map_err(|e| Problem::Malformed(format!("the document could not be read: {e}")))?;
        if doc.schema != SCHEMA {
            return Err(Problem::Schema { found: doc.schema });
        }
        let mut seen: BTreeMap<String, (String, u64)> = BTreeMap::new();
        for (name, section) in &doc.engines {
            if engine_of(name).is_none() {
                return Err(Problem::Malformed(format!("unknown engine {name:?} in the document")));
            }
            for v in &section.versions {
                if v.version.trim().is_empty() {
                    return Err(Problem::Malformed(format!("a {name} version has no version string")));
                }
                for a in &v.assets {
                    if a.name.is_empty() || a.name.contains(['/', '\\']) {
                        return Err(Problem::Malformed(format!("{:?} is not a file name", a.name)));
                    }
                    if a.size == 0 {
                        return Err(Problem::Malformed(format!("{} is listed with no size", a.name)));
                    }
                    if !plinth_core::hash::is_valid_sha256(&a.sha256()) {
                        return Err(Problem::Malformed(format!("{} is listed with an invalid SHA-256", a.name)));
                    }
                    match seen.get(&a.name) {
                        Some((sha, size)) if *sha != a.sha256() || *size != a.size => {
                            return Err(Problem::Malformed(format!("{} is listed twice with different checksums, so neither can be trusted", a.name)))
                        }
                        Some(_) => {}
                        None => {
                            seen.insert(a.name.clone(), (a.sha256(), a.size));
                        }
                    }
                }
            }
        }
        Ok(doc)
    }

    pub fn engine(&self, engine: EngineId) -> Option<&EngineSection> {
        self.engines.get(engine.as_str())
    }

    /// The file `name` of `engine`, with the version section it belongs to.
    pub fn asset(&self, engine: EngineId, name: &str) -> Option<(&VersionSection, &AssetEntry)> {
        self.engine(engine)?.versions.iter().find_map(|v| v.assets.iter().find(|a| a.name == name).map(|a| (v, a)))
    }

    /// The versions of `engine` this document lists.
    pub fn versions(&self, engine: EngineId) -> &[VersionSection] {
        self.engine(engine).map(|e| e.versions.as_slice()).unwrap_or_default()
    }

    /// The newest version listed for `engine` by version order ([`crate::update::issues::compare_versions`]), for a
    /// message when `api.github.com` does not answer.
    pub fn newest(&self, engine: EngineId) -> Option<&VersionSection> {
        self.versions(engine).iter().reduce(|a, b| match crate::update::issues::compare_versions(&b.version, &a.version) {
            Some(std::cmp::Ordering::Greater) => b,
            _ => a,
        })
    }
}

fn engine_of(name: &str) -> Option<EngineId> {
    EngineId::ALL.iter().copied().find(|e| e.as_str() == name)
}

// ---- what can be wrong with a source -----------------------------------------------------------

/// Why a document from one source was not used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// The signature does not verify with any key Plinth trusts: the bytes changed after signing, or another key signed
    /// them. **Stops the walk** — see the module docs.
    Signature(String),
    /// The document says it is older than one already accepted.
    Replay { offered: u64, accepted: u64 },
    /// The document says it is no longer valid.
    Expired { at: String },
    /// A schema this build does not know.
    Schema { found: u32 },
    /// The document is not the document it claims to be.
    Malformed(String),
    /// No source could be asked, or none answered (the collected reasons: source, and what it said).
    Unreachable(Vec<String>),
}

impl Problem {
    /// Whether the walk stops here (the signature is the one thing a source must never get wrong), or the next source
    /// may still be asked.
    pub fn stops_the_walk(&self) -> bool {
        matches!(self, Problem::Signature(_))
    }

    /// One sentence for a log or a report: which source, and what was wrong with what it had.
    pub fn sentence(&self) -> String {
        match self {
            Problem::Signature(detail) => format!("The signed engine list was not accepted: {detail}. Nothing was installed from it."),
            Problem::Replay { offered, accepted } => {
                format!("A source offered signed engine list #{offered}, but #{accepted} was already accepted, so it was ignored (an older list must not replace a newer one).")
            }
            Problem::Expired { at } => format!("The signed engine list expired on {at}, so it was not used."),
            Problem::Schema { found } => format!("The signed engine list uses format {found}, which this Plinth does not read; update Plinth."),
            Problem::Malformed(detail) => format!("The signed engine list could not be used: {detail}."),
            Problem::Unreachable(reasons) => {
                if reasons.is_empty() {
                    "The signed engine list could not be fetched: no source was asked.".into()
                } else {
                    format!("The signed engine list could not be fetched: {}.", reasons.join("; "))
                }
            }
        }
    }
}

/// An engine manifest accepted by [`Trust`] after the signature, schema, expiry and replay checks.
///
/// Fields are private on purpose. Installation-side code can consume this value without
/// re-verifying bytes, and it cannot be built from a public `Doc` or a test-only manifest
/// override: production paths obtain it only from [`Trust::accept_trusted`],
/// [`load_with_trusted`], [`load_trusted`], or [`crate::update::Updater::trusted_manifest`].
#[derive(Debug, Clone)]
pub struct TrustedManifest {
    doc: Doc,
    via: Option<String>,
    notes: Vec<String>,
}

impl TrustedManifest {
    /// The accepted document.
    pub fn doc(&self) -> &Doc {
        &self.doc
    }

    /// The sequence the accepted signature covered.
    pub fn sequence(&self) -> u64 {
        self.doc.sequence
    }

    /// The source the document came from, when it was loaded through a fetch walk.
    pub fn via(&self) -> Option<&str> {
        self.via.as_deref()
    }

    /// What earlier sources said or why they were skipped, when loaded through a fetch walk.
    pub fn notes(&self) -> &[String] {
        &self.notes
    }

    /// Give up the wrapper (an internal convenience; still only reachable through a Trust result).
    pub fn into_doc(self) -> Doc {
        self.doc
    }
}

/// The document a signature's trusted comment must name (see [`plinth_core::appupdate::trust`]: the app's channel does
/// the same for `latest.json`).
pub const FILE: &str = "engine-manifest.json";

/// The trusted comment names the file and the `sequence` it signed, so a signature cannot be paired with a document that
/// only happens to parse: `file:engine-manifest.json sequence:7`.
fn check_comment(comment: &str, sequence: u64) -> Result<(), Problem> {
    let mut file = None;
    let mut named = None;
    for token in comment.split_whitespace() {
        if let Some(v) = token.strip_prefix("file:") {
            file = Some(v);
        } else if let Some(v) = token.strip_prefix("sequence:") {
            named = v.parse::<u64>().ok();
        }
    }
    if file != Some(FILE) {
        return Err(Problem::Malformed(format!("the signature's trusted comment names the file {:?}, not {FILE}", file.unwrap_or("(none)"))));
    }
    if named != Some(sequence) {
        return Err(Problem::Malformed(format!("the signature's trusted comment names sequence {}, not {sequence}", named.map(|n| n.to_string()).unwrap_or_else(|| "(none)".into()))));
    }
    Ok(())
}

// ---- the trusted set ---------------------------------------------------------------------------

/// The keys Plinth accepts, and what a document has to beat to be used.
#[derive(Debug, Default, Serialize, Deserialize)]
struct State {
    #[serde(default)]
    sequence: u64,
    #[serde(default)]
    keys: Vec<NextKey>,
    #[serde(default)]
    accepted_at: Option<String>,
}

/// Decides whether a signed document may be used, and remembers what it learned (rotation, sequence).
pub struct Trust {
    /// The trusted public keys, in the order they are tried: the compiled-in ones first, then the adopted ones.
    keys: Vec<ManifestKey>,
    state: State,
    /// `None` keeps everything in memory (a test, or a caller that does not want a cache).
    cache: Option<PathBuf>,
}

impl std::fmt::Debug for Trust {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Trust").field("keys", &self.key_ids()).field("sequence", &self.state.sequence).field("cache", &self.cache).finish()
    }
}

impl Trust {
    /// The keys compiled into Plinth ([`PINNED_KEYS`]), with the cache of the library they belong to.
    pub fn in_library(lib: &Library) -> Self {
        Self::with_pinned(&lib.root().join("cache").join("engines"))
    }

    /// [`Trust::in_library`] for a cache folder given directly.
    pub fn with_pinned(cache_dir: &Path) -> Self {
        let mut t = Self::with_keys(PINNED_KEYS);
        t.cache = Some(cache_dir.join(TRUST_FILE));
        t.load();
        t
    }

    /// A set of keys given directly, in memory only. For a test, and for a build that pins its keys another way.
    pub fn with_keys(keys: &[&str]) -> Self {
        let parsed = keys.iter().filter_map(|k| ManifestKey::parse(k).ok()).collect();
        Self { keys: parsed, state: State::default(), cache: None }
    }

    /// The key ids Plinth trusts, in the order they are tried.
    pub fn key_ids(&self) -> Vec<String> {
        self.keys.iter().map(ManifestKey::key_id_hex).collect()
    }

    /// The highest sequence accepted so far.
    pub fn sequence(&self) -> u64 {
        self.state.sequence
    }

    fn load(&mut self) {
        let Some(path) = &self.cache else { return };
        let Ok(bytes) = std::fs::read(path) else { return };
        let Ok(state) = serde_json::from_slice::<State>(&bytes) else { return };
        self.state.sequence = state.sequence;
        self.state.accepted_at = state.accepted_at;
        for k in state.keys {
            self.adopt(&k);
        }
    }

    fn save(&self) {
        let Some(path) = &self.cache else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let state = State { sequence: self.state.sequence, keys: self.state.keys.clone(), accepted_at: self.state.accepted_at.clone() };
        let tmp = path.with_extension("json.tmp");
        if let Ok(bytes) = serde_json::to_vec_pretty(&state) {
            if std::fs::write(&tmp, bytes).is_ok() {
                let _ = std::fs::rename(&tmp, path);
            }
        }
    }

    /// Adds a key to the trusted set, once. The id is read from the key's own bytes, never from the document: a
    /// document cannot name one id and carry another key. A key that does not parse is dropped.
    fn adopt(&mut self, key: &NextKey) {
        let Ok(parsed) = ManifestKey::parse(&key.key) else { return };
        let id = parsed.key_id_hex();
        if self.keys.iter().any(|have| have.key_id_hex() == id) {
            return;
        }
        self.state.keys.push(NextKey { id, key: parsed.encoded().to_string() });
        self.keys.push(parsed);
    }

    /// Verifies `bytes` against `signature` (a `.minisig` file) and, when the signature is good, whether the document
    /// may be used at all (replay, expiry, schema) and what it teaches (rotation, sequence).
    ///
    /// A returned `Ok` means the document is authentic and may be read. Every `Err` names the source problem, and
    /// [`Problem::stops_the_walk`] says whether the caller may ask another source.
    pub fn accept(&mut self, bytes: &[u8], signature: &str) -> Result<Doc, Problem> {
        Ok(self.accept_trusted(bytes, signature)?.into_doc())
    }

    /// Verifies `bytes` against `signature` and returns an opaque [`TrustedManifest`].
    ///
    /// This is the same verification and state update as [`Trust::accept`], but the result
    /// cannot be constructed from a public document DTO and can therefore be consumed by
    /// installation-side APIs that must not accept a test double as trusted.
    pub fn accept_trusted(&mut self, bytes: &[u8], signature: &str) -> Result<TrustedManifest, Problem> {
        // The same verifier the app's own signed update channel uses (`plinth_core::appupdate::trust`): the bytes are
        // proven before a single field of the document is read, by any key Plinth trusts.
        let comment = match verify_detached(bytes, signature, &self.keys) {
            Ok(comment) => comment,
            // A signature that is present and does not verify is the one failure a source must never get wrong: it
            // stops the walk. A signature file that cannot be read at all is a broken mirror, and the next source is
            // still asked.
            Err(SignatureError::Invalid) => return Err(Problem::Signature("the signature does not match these bytes".into())),
            Err(SignatureError::UnknownKey(id)) => return Err(Problem::Signature(format!("it is signed by key {id}, which Plinth does not trust"))),
            Err(SignatureError::Missing) => return Err(Problem::Malformed("the signature file is empty".into())),
            Err(e @ SignatureError::Malformed(_)) => return Err(Problem::Malformed(e.to_string())),
            Err(e @ SignatureError::Comment { .. }) => return Err(Problem::Malformed(e.to_string())),
        };
        let doc = Doc::parse(bytes)?;
        check_comment(&comment, doc.sequence)?;
        if doc.sequence < self.state.sequence {
            return Err(Problem::Replay { offered: doc.sequence, accepted: self.state.sequence });
        }
        if let Some(at) = &doc.expires_at {
            match crate::build_manifest::parse_rfc3339_utc(at) {
                Some(t) if t < now_secs() => return Err(Problem::Expired { at: at.clone() }),
                Some(_) => {}
                None => return Err(Problem::Malformed(format!("expires_at {at:?} is not an RFC 3339 time"))),
            }
        }
        // Verified and usable: what it teaches is kept, so the next document may be signed by a rotated key.
        self.state.sequence = doc.sequence;
        self.state.accepted_at = Some(crate::library::utc_iso(std::time::SystemTime::now()));
        for k in &doc.next_keys {
            if !k.id.is_empty() && k.id.chars().all(|c| c.is_ascii_hexdigit()) {
                self.adopt(k);
            }
        }
        self.save();
        Ok(TrustedManifest { doc, via: None, notes: Vec::new() })
    }
}

fn now_secs() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

// ---- fetching ----------------------------------------------------------------------------------

/// A verified document and where it came from.
#[derive(Debug, Clone)]
pub struct Verified {
    pub doc: Doc,
    /// The source the document came from (the mirror that carried it, or the official address).
    pub via: String,
    /// What the sources before it said, and why they were skipped.
    pub notes: Vec<String>,
}

/// Fetches [`URLS`] in order, each through the mirrors, verifies the document and returns it.
///
/// `fetch` answers one address (`Ok(text)`) or names why it could not (`Err(reason)`); [`fetch_with`] takes it so a
/// test can answer without a network, and [`load`] tries the official address and then every configured mirror with
/// [`crate::update::GithubClient::get_text_exact`], keeping each document and its signature on one origin.
///
/// The walk stops at once on [`Problem::Signature`]. Everything else is a note and the next source is asked; when no
/// source produced a document the `Err` carries every note, so the caller can say which sources were asked and what
/// each said.
pub fn load_with(urls: &[String], fetch: impl FnMut(&str) -> Result<String, String>, trust: &mut Trust) -> Result<Verified, Problem> {
    let trusted = load_with_trusted(urls, fetch, trust)?;
    Ok(Verified {
        doc: trusted.doc,
        via: trusted.via.unwrap_or_default(),
        notes: trusted.notes,
    })
}

/// Like [`load_with`], but returns the opaque [`TrustedManifest`] that installation-side
/// code consumes. The signature, expiry, replay and comment checks are the same.
pub fn load_with_trusted(urls: &[String], mut fetch: impl FnMut(&str) -> Result<String, String>, trust: &mut Trust) -> Result<TrustedManifest, Problem> {
    let mut notes: Vec<String> = Vec::new();
    for url in urls {
        let body = match fetch(url) {
            Ok(b) => b,
            Err(e) => {
                notes.push(format!("{} did not answer ({e})", crate::mirrors::source_label(url)));
                continue;
            }
        };
        let sig_url = format!("{url}.minisig");
        let sig = match fetch(&sig_url) {
            Ok(s) => s,
            Err(e) => {
                notes.push(format!("{} answered but its signature {} could not be fetched ({e})", crate::mirrors::source_label(url), crate::mirrors::source_label(&sig_url)));
                continue;
            }
        };
        match trust.accept_trusted(body.as_bytes(), &sig) {
            Ok(mut trusted) => {
                trusted.via = Some(crate::mirrors::source_label(url));
                trusted.notes = notes;
                return Ok(trusted);
            }
            Err(p) if p.stops_the_walk() => return Err(p),
            Err(p) => notes.push(format!("{}: {}", crate::mirrors::source_label(url), p.sentence())),
        }
    }
    Err(Problem::Unreachable(notes))
}

/// Fetch a document and its signature from the same origin. A reachable stale mirror
/// cannot mask the current list. Signature rejection still stops the walk.
pub fn load(gh: &crate::update::GithubClient, trust: &mut Trust) -> Result<Verified, Problem> {
    load_with(&sources_for(gh), |url| gh.get_text_exact(url), trust)
}

/// Like [`load`], but returns the opaque [`TrustedManifest`].
pub fn load_trusted(gh: &crate::update::GithubClient, trust: &mut Trust) -> Result<TrustedManifest, Problem> {
    load_with_trusted(&sources_for(gh), |url| gh.get_text_exact(url), trust)
}

fn sources_for(gh: &crate::update::GithubClient) -> Vec<String> {
    let mut sources = urls(&gh.web);
    for url in urls(&gh.web) {
        sources.extend(gh.download_urls(&url).into_iter().filter(|s| s != &url));
    }
    sources
}

/// The verified document of this process, loaded once and kept (an update asks about four engines in a row).
#[derive(Debug, Default)]
pub struct Cache {
    state: Mutex<Option<(Option<Verified>, Option<Problem>)>>,
}

impl Cache {
    /// The document, loading it on the first call and keeping both the answer and the problem: a caller that asks again
    /// (the check of the next engine) must not be told a different story. `None` for the document when no source
    /// produced one — never a reason to refuse an update by itself, because `api.github.com` is still asked.
    pub fn get(&self, load: impl FnOnce() -> Result<Verified, Problem>) -> (Option<Verified>, Option<Problem>) {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(done) = guard.as_ref() {
            return done.clone();
        }
        let done = match load() {
            Ok(v) => (Some(v), None),
            Err(p) => (None, Some(p)),
        };
        *guard = Some(done.clone());
        done
    }

    /// Forgets what was loaded (a `--refresh` check).
    pub fn clear(&self) {
        *self.state.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }
}

/// Cache of an opaque [`TrustedManifest`], used by the updater so legacy display and the
/// type-safe installation path share one verified load without exposing a forgeable DTO.
#[derive(Debug, Default)]
pub(crate) struct TrustedCache {
    state: Mutex<Option<(Option<TrustedManifest>, Option<Problem>)>>,
}

impl TrustedCache {
    pub(crate) fn get(&self, load: impl FnOnce() -> Result<TrustedManifest, Problem>) -> (Option<TrustedManifest>, Option<Problem>) {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(done) = guard.as_ref() {
            return done.clone();
        }
        let done = match load() {
            Ok(v) => (Some(v), None),
            Err(p) => (None, Some(p)),
        };
        *guard = Some(done.clone());
        done
    }

    pub(crate) fn clear(&self) {
        *self.state.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Vec<u8> {
        let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures").join("engine-manifest").join(name);
        std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
    }

    fn fixture_text(name: &str) -> String {
        String::from_utf8(fixture(name)).unwrap()
    }

    /// The test key the fixtures are signed with (`keys/test-key-a.pub`, id `8B4C0D1E2F3A4B5C`). It is deliberately
    /// **not** [`PINNED_KEYS`]: the production key signs published documents, this one signs the fixtures, and the two
    /// must never be the same key.
    const FIXTURE_TEST_KEY: &str = "RUSLTA0eLzpLXOof2JSyCaWzj2nbTZUgHYAqAegoIfRbmiwhsll526yz";

    fn trust() -> Trust {
        // the key the fixtures are signed with
        Trust::with_keys(&[FIXTURE_TEST_KEY])
    }

    #[test]
    fn the_production_key_is_not_the_fixture_key() {
        let production = Trust::with_keys(PINNED_KEYS);
        assert_eq!(production.key_ids(), vec!["A7C4E2D19B6F3058".to_string()], "the release key id compiled into Plinth");
        assert!(
            !production.key_ids().contains(&"8B4C0D1E2F3A4B5C".to_string()),
            "the committed fixture key must never be a key a released Plinth accepts"
        );
    }

    #[test]
    fn the_signature_is_checked_before_anything_else_and_a_changed_byte_stops_the_walk() {
        let mut t = trust();
        let doc = t.accept(&fixture("engine-manifest.json"), &fixture_text("engine-manifest.json.minisig")).unwrap();
        assert_eq!(doc.sequence, 7);
        assert_eq!(doc.asset(EngineId::LlamaCpp, "llama-b12971-bin-win-cpu-x64.zip").unwrap().1.size, 25_598_807);

        // one changed byte in the document: refused, and the walk stops (no other source is asked)
        let mut changed = fixture("engine-manifest.json");
        let i = changed.len() / 2;
        changed[i] ^= 1;
        let e = t.accept(&changed, &fixture_text("engine-manifest.json.minisig")).unwrap_err();
        assert!(matches!(e, Problem::Signature(_)), "{e:?}");
        assert!(e.stops_the_walk());
        assert!(e.sentence().contains("signature does not match"), "{}", e.sentence());

        // the document is fine but the signature was swapped for another document's
        let e = t.accept(&fixture("tampered.json"), &fixture_text("engine-manifest.json.minisig")).unwrap_err();
        assert!(matches!(e, Problem::Signature(_)), "{e:?}");
    }

    #[test]
    fn a_document_signed_by_a_key_plinth_does_not_trust_is_refused() {
        let mut t = trust();
        let e = t.accept(&fixture("signed-by-other-key.json"), &fixture_text("signed-by-other-key.json.minisig")).unwrap_err();
        assert!(matches!(e, Problem::Signature(_)), "{e:?}");
        assert!(e.stops_the_walk());
        assert!(e.sentence().contains("does not trust"), "{}", e.sentence());
        // and it did not teach Plinth the other key
        assert_eq!(t.key_ids(), vec!["8B4C0D1E2F3A4B5C".to_string()]);
    }

    #[test]
    fn a_rotation_is_adopted_only_from_a_document_a_trusted_key_signed() {
        let mut t = trust();
        assert_eq!(t.key_ids().len(), 1);
        t.accept(&fixture("rotation.json"), &fixture_text("rotation.json.minisig")).unwrap();
        assert_eq!(t.key_ids(), vec!["8B4C0D1E2F3A4B5C".to_string(), "3D9E5F6A7B8C9D0E".to_string()], "the key the document names is now trusted");
        // the next document may be signed by the new key, which the first set refused
        let doc = t.accept(&fixture("signed-by-other-key.json"), &fixture_text("signed-by-other-key.json.minisig")).unwrap();
        assert_eq!(doc.sequence, 9, "the new key signs the next publication");
        // the adopted keys and the sequence survive a restart of the process (the library's cache file)
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path()).unwrap();
        let mut t2 = Trust::with_keys(&[]);
        t2.cache = Some(dir.path().join(TRUST_FILE));
        t2.keys = trust().keys;
        t2.accept(&fixture("rotation.json"), &fixture_text("rotation.json.minisig")).unwrap();
        let mut t3 = Trust::with_keys(&[]);
        t3.cache = Some(dir.path().join(TRUST_FILE));
        t3.keys = trust().keys;
        t3.load();
        assert_eq!(t3.sequence(), 8);
        assert!(t3.key_ids().contains(&"3D9E5F6A7B8C9D0E".to_string()));
        t3.accept(&fixture("signed-by-other-key.json"), &fixture_text("signed-by-other-key.json.minisig")).unwrap();
    }

    #[test]
    fn an_older_document_is_not_a_replacement_and_a_newer_one_is() {
        let mut t = trust();
        t.accept(&fixture("engine-manifest.json"), &fixture_text("engine-manifest.json.minisig")).unwrap();
        let e = t.accept(&fixture("replay.json"), &fixture_text("replay.json.minisig")).unwrap_err();
        assert_eq!(e, Problem::Replay { offered: 3, accepted: 7 });
        assert!(!e.stops_the_walk(), "another source may still be asked");
        assert!(e.sentence().contains("#3") && e.sentence().contains("#7"), "{}", e.sentence());
        // the same document again is fine (a second engine asks for it), and it keeps the sequence
        t.accept(&fixture("engine-manifest.json"), &fixture_text("engine-manifest.json.minisig")).unwrap();
        t.accept(&fixture("rotation.json"), &fixture_text("rotation.json.minisig")).unwrap();
        assert_eq!(t.sequence(), 8);
    }

    #[test]
    fn the_trusted_comment_must_name_this_file_and_this_sequence() {
        // a valid signature over the right bytes, whose trusted comment names another sequence: refused, and the walk
        // goes on (it is a broken publication, not a signature that lies about the bytes)
        let mut t = trust();
        let e = t.accept(&fixture("wrong-comment.json"), &fixture_text("wrong-comment.json.minisig")).unwrap_err();
        assert!(matches!(e, Problem::Malformed(_)), "{e:?}");
        assert!(e.sentence().contains("names sequence 99"), "{}", e.sentence());
        assert!(!e.stops_the_walk());
        assert_eq!(t.sequence(), 0);
    }

    #[test]
    fn an_expired_or_unknown_document_is_skipped_and_says_so() {
        let mut t = trust();
        let e = t.accept(&fixture("expired.json"), &fixture_text("expired.json.minisig")).unwrap_err();
        assert!(matches!(e, Problem::Expired { .. }), "{e:?}");
        assert!(e.sentence().contains("expired on 2020-01-01"), "{}", e.sentence());
        assert!(!e.stops_the_walk());
        let e = t.accept(&fixture("schema-99.json"), &fixture_text("schema-99.json.minisig")).unwrap_err();
        assert_eq!(e, Problem::Schema { found: 99 });
        assert!(e.sentence().contains("update Plinth"), "{}", e.sentence());
        // a document that lists one file with two different checksums cannot be used at all
        let e = t.accept(&fixture("two-checksums.json"), &fixture_text("two-checksums.json.minisig")).unwrap_err();
        assert!(matches!(e, Problem::Malformed(_)), "{e:?}");
        assert!(e.sentence().contains("listed twice"), "{}", e.sentence());
        // none of them moved the sequence
        assert_eq!(t.sequence(), 0);
    }

    #[test]
    fn the_fixture_carries_the_pins_plinth_itself_has() {
        // the format can carry exactly what the compiled-in pins carry, which is what makes it a pin channel — on both
        // platforms, because one document names the files of both
        use crate::platform::HostPlatform;
        let doc = Doc::parse(&fixture("engine-manifest.json")).unwrap();
        for platform in [HostPlatform::Windows, HostPlatform::Linux] {
            for backend in [crate::types::Backend::Cpu, crate::types::Backend::Cuda13] {
                for a in crate::llama_cpp::catalog::assets_for(backend, platform) {
                    let listed = doc.asset(EngineId::LlamaCpp, a.file).unwrap_or_else(|| panic!("{} is not in the fixture", a.file)).1;
                    assert_eq!(listed.sha256(), a.sha256, "{}", a.file);
                    assert_eq!(listed.size, a.size, "{}", a.file);
                }
            }
        }
        let strata = doc.asset(EngineId::Strata, crate::assets::STRATA_ENGINE_CUDA13.name).unwrap().1;
        assert_eq!(strata.sha256(), crate::assets::STRATA_ENGINE_CUDA13.sha256);
        assert_eq!(doc.newest(EngineId::Strata).unwrap().version, "0.1.77");
        // an engine the document does not list has nothing
        assert!(doc.asset(EngineId::Basalt, "nothing.zip").is_none());
    }

    #[test]
    fn the_walk_takes_the_first_good_source_and_names_the_others() {
        let mut t = trust();
        let body = String::from_utf8(fixture("engine-manifest.json")).unwrap();
        let sig = fixture_text("engine-manifest.json.minisig");
        let url = urls("https://github.com")[0].clone();
        // the one source answers, but with an expired document: it is skipped, and the reason is kept
        let expired = String::from_utf8(fixture("expired.json")).unwrap();
        let expired_sig = fixture_text("expired.json.minisig");
        let mut asked = Vec::new();
        let doc_urls = urls("https://github.com");
        let got = load_with(
            &doc_urls,
            |u| {
                asked.push(u.to_string());
                if u == url.as_str() {
                    Ok(expired.clone())
                } else if u == format!("{url}.minisig").as_str() {
                    Ok(expired_sig.clone())
                } else {
                    Err("no such address".into())
                }
            },
            &mut t,
        )
        .unwrap_err();
        assert!(matches!(got, Problem::Unreachable(_)), "{got:?}");
        assert!(got.sentence().contains("expired on"), "{}", got.sentence());
        assert_eq!(asked.len(), 2, "the document and its signature of the one URL in URLS");

        // a source that answers with a document and its signature is used, and the notes keep what the earlier ones said
        let got = load_with(
            &doc_urls,
            |u| {
                if u.ends_with(".minisig") {
                    Ok(sig.clone())
                } else {
                    Ok(body.clone())
                }
            },
            &mut t,
        )
        .unwrap();
        assert_eq!(got.doc.sequence, 7);
        assert_eq!(got.via, "github.com");
    }

    #[test]
    fn a_bad_signature_from_one_source_stops_the_walk_instead_of_trying_the_next() {
        let mut t = trust();
        let mut asked = 0;
        let e = load_with(
            &urls("https://github.com"),
            |_u| {
                asked += 1;
                if asked == 1 {
                    Ok(String::from_utf8(fixture("tampered.json")).unwrap())
                } else if asked == 2 {
                    Ok(fixture_text("engine-manifest.json.minisig"))
                } else {
                    panic!("the walk must stop at the bad signature")
                }
            },
            &mut t,
        )
        .unwrap_err();
        assert!(matches!(e, Problem::Signature(_)), "{e:?}");
        assert_eq!(asked, 2);
    }
}
