//! Hard disk-budget guard: how many new bytes Plinth may add to one library over all its runs.
//!
//! `PLINTH_MAX_NEW_BYTES` (decimal bytes) is a hard ceiling for tests and unattended runs: unset (or empty) means no limit and
//! nothing is tracked, so normal users never see this module. It has **one meaning everywhere** — the new bytes added to one
//! library, summed over every run — and the desktop app's guard (in `plinth-desktop`) reads it the same way: a plan is
//! refused when the library's remaining room cannot hold it. Nothing reads it as "per action on its own".
//!
//! * The running total lives in `<library>/.budget.json` and is shared by every process that
//!   uses the library. Each read-modify-write holds an exclusive lock on that file.
//! * A step asks first: [`Budget::begin`] (or [`Budget::check`]) compares the planned new bytes
//!   with what is left and refuses with [`BudgetError::Exceeded`] before anything is written.
//! * While writing, the step reports its bytes to the [`Tally`]. The moment the real total passes
//!   the limit the meter returns [`BudgetError::Overrun`]; the step must stop and delete what it
//!   wrote (then call [`Tally::refund`], so the ledger matches the disk again).
//! * The ledger counts bytes *written*, not bytes still on disk. A download that is paused or
//!   fails keeps its partial file and its bytes stay counted. Bytes that leave the disk are given
//!   back only when Plinth deletes them itself **and** the ledger charged them: the ledger keeps a
//!   record of every path it charged (the partial file of a download, the folder a conversion
//!   wrote), and a cleanup gives back only the charged bytes of paths it really deleted. A write
//!   charges the path it writes, so the record of a file holds exactly the bytes this ledger
//!   charged for it: a resumed download adds only the bytes it writes to the record an earlier run
//!   left on the same partial file, bytes that were on disk before the ledger existed have no
//!   record, and the record follows the file when Plinth renames it onto its destination
//!   ([`Budget::rename_charged`], or [`Tally::rename_charged`] through the writing step's meter).
//!   A step that fails gives back only what it really deleted, and only what was charged to that
//!   path; a cleanup through Plinth (the desktop's cache page) calls [`Budget::give_back_deleted`].
//!   A path
//!   that disappears without Plinth deleting it keeps its charge: the ledger cannot tell what
//!   happened to those bytes, the refusal still speaks of the total, and the cleanup reply names
//!   the record once ([`Budget::dead_records`]). A folder the user deletes in Explorer is not
//!   noticed, so every refusal says that deleting `.budget.json` starts a new budget.
//! * Planned bytes of steps that run at the same time inside one process are held back, so two
//!   parallel steps cannot both claim the same remaining room. Other processes see only the bytes
//!   already written.
//! * Hardlinking a file into the library writes no new bytes and is not counted.
//!
//! ## What the budget covers
//!
//! * One budget per library (the ledger sits in the library root). The total is cumulative over
//!   all runs, not per run and not per file.
//! * Counted: model downloads, pinned asset downloads (engine builds, tools), unpacking of
//!   archives, output of conversions, the native Basalt pack (its 34.4 GB download, or the 4.17 GB
//!   patch and the pack it rebuilds) and engine updates (download and unpack).
//!
//! ## What it does not cover
//!
//! * The app's own update download (`<data folder>\updates`, outside every library). It is one
//!   signed installer, kept in memory while it downloads, so it is not asked against a budget.
//! * Reservation across processes. Two programs that use the same library at the same moment
//!   each see only the bytes the other has already written, so together they can pass the limit
//!   by what both have planned. Each program alone still stops at the limit.
//! * Bytes deleted later are not given back unless the ledger charged them and Plinth deleted them:
//!   a cleanup reports the paths it removed (see [`Budget::give_back_deleted`]). Anything written
//!   outside the library root (logs, settings, the data folder) is not counted.

use std::collections::{BTreeMap, HashMap};
use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Mutex, OnceLock,
};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Name of the environment variable that sets the limit.
pub const ENV: &str = "PLINTH_MAX_NEW_BYTES";
/// File name of the ledger inside the library root.
pub const FILE_NAME: &str = ".budget.json";

/// Written bytes are added to the ledger in blocks of this size (a check against the limit is
/// exact in between, see [`Tally::wrote`]).
const FLUSH_BYTES: u64 = 16 << 20;
const MIN_FLUSH_BYTES: u64 = 1 << 20;
const LOG_KEEP: usize = 40;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BudgetError {
    #[error("PLINTH_MAX_NEW_BYTES is {value:?}, which is not a number of bytes. Use digits only, for example 5000000000.")]
    BadValue { value: String },

    #[error(
        "Disk budget (PLINTH_MAX_NEW_BYTES={limit} bytes) would be exceeded: {what} needs about {needed} more bytes, \
         but only {remaining} are left ({used} already used). Nothing was written. \
         Raise the limit, or delete {ledger} to start a new budget."
    )]
    Exceeded { what: String, needed: u64, used: u64, limit: u64, remaining: u64, ledger: String },

    #[error(
        "Disk budget (PLINTH_MAX_NEW_BYTES={limit} bytes) was exceeded while writing {what}: {used} bytes are used now. \
         The step was stopped and what it had written was removed. Raise the limit, or delete {ledger} to start a new budget."
    )]
    Overrun { what: String, used: u64, limit: u64, ledger: String },

    #[error("The disk budget file {path} cannot be used: {reason}. Delete it to start a new budget.")]
    Ledger { path: String, reason: String },
}

impl plinth_core::msg::HasCode for BudgetError {
    fn coded(&self) -> plinth_core::msg::Coded {
        use plinth_core::msg::{Code as C, Coded};
        match self {
            BudgetError::BadValue { value } => Coded::new(C::BudgetBadValue).with("value", value.clone()),
            BudgetError::Exceeded { what, needed, used, limit, remaining, ledger } => Coded::new(C::BudgetExceeded)
                .with("what", what.clone())
                .with("needed", *needed)
                .with("used", *used)
                .with("limit", *limit)
                .with("remaining", *remaining)
                .with("ledger", ledger.clone()),
            BudgetError::Overrun { what, used, limit, ledger } => {
                Coded::new(C::BudgetOverrun).with("what", what.clone()).with("used", *used).with("limit", *limit).with("ledger", ledger.clone())
            }
            BudgetError::Ledger { path, reason } => Coded::new(C::BudgetLedger).with("path", path.clone()).with("reason", reason.clone()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChargeClaim {
    token: String,
    from: String,
    to: String,
    bytes: u64,
}

impl ChargeClaim {
    pub fn token(&self) -> &str {
        &self.token
    }
    pub fn from_key(&self) -> &str {
        &self.from
    }
    pub fn to_key(&self) -> &str {
        &self.to
    }
    pub fn bytes(&self) -> u64 {
        self.bytes
    }
}

/// Refusal reasons for atomic charged-path ownership claims. A reversal never
/// falls back to guessing ownership from a path or an equal byte count.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ChargeClaimError {
    #[error(transparent)]
    Budget(#[from] BudgetError),

    #[error("charge transfer source and target are the same ledger key: {key}")]
    SamePath { key: String },

    #[error("charge target {key} already has a ledger record ({bytes} bytes); refusing to overwrite it")]
    TargetOccupied { key: String, bytes: u64 },

    #[error("charge source {key} is outside the library ledger or has no charge record")]
    SourceMissing { key: String },

    #[error("charge source {key} has {found} bytes, expected {expected}")]
    SourceMismatch { key: String, expected: u64, found: u64 },

    #[error("charge claim {token} is missing or no longer owns its ledger record")]
    ClaimLost { token: String },

    #[error("cannot reverse charge claim {token}: staging key {key} already has a ledger record ({bytes} bytes)")]
    ReverseTargetOccupied { token: String, key: String, bytes: u64 },
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Ledger {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    used_bytes: u64,
    /// Every file and folder this ledger charged, by library-relative path (lower case, `/` between parts), with the bytes
    /// charged for it. A cleanup gives bytes back only for a path in here, so bytes that existed before the ledger, or that
    /// something else wrote, are never refunded. The sum is never larger than `used_bytes` (see `give_back_deleted`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    charged: BTreeMap<String, u64>,
    /// The last steps that wrote something, newest last. For humans.
    #[serde(default)]
    log: Vec<LogEntry>,
    /// Unique ownership records for charged paths transferred under the
    /// ledger lock. Old readers ignore the optional field; old writers drop it
    /// on their next write, which makes new reversals fail safely as
    /// `ClaimLost` rather than moving or refunding a guessed record.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    claims: BTreeMap<String, ChargeClaim>,
}

fn next_claim_token() -> String {
    static NEXT_CLAIM: AtomicU64 = AtomicU64::new(1);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!(
        "{}-{nanos:x}-{:x}",
        std::process::id(),
        NEXT_CLAIM.fetch_add(1, Ordering::Relaxed)
    )
}

fn invalidate_claims_for_keys(ledger: &mut Ledger, keys: &[&str]) {
    if ledger.claims.is_empty() {
        return;
    }
    ledger.claims.retain(|_, claim| {
        !keys
            .iter()
            .any(|key| *key == claim.from || *key == claim.to)
    });
}

#[derive(Debug, Serialize, Deserialize)]
struct LogEntry {
    what: String,
    bytes: u64,
    at_unix: u64,
    /// Bytes taken out of the total again because Plinth deleted what they were (a cleanup, a failed step).
    #[serde(default, skip_serializing_if = "is_zero")]
    freed: u64,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// Add a step's charges to the ledger, never more than the total counts (the sum of the charged paths stays at or below
/// `used_bytes`). A run that was resumed from a part file written before the ledger existed can report more bytes for a file than
/// the ledger ever charged for it; the record then stays under, which costs a refund and never room.
fn add_charges(l: &mut Ledger, charges: &BTreeMap<String, u64>) {
    if !charges.is_empty() {
        let keys: Vec<&str> = charges.keys().map(String::as_str).collect();
        invalidate_claims_for_keys(l, &keys);
    }
    for (path, bytes) in charges {
        let already = l.charged.get(path).copied().unwrap_or(0);
        let others = l.charged.values().fold(0u64, |a, b| a.saturating_add(*b)).saturating_sub(already);
        let room = l.used_bytes.saturating_sub(others).saturating_sub(already);
        let take = (*bytes).min(room);
        if take > 0 {
            l.charged.insert(path.clone(), already.saturating_add(take));
        }
    }
}

fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Planned bytes of the steps that are running now in this process, per ledger file.
fn pending() -> &'static Mutex<HashMap<String, u64>> {
    static P: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();
    P.get_or_init(|| Mutex::new(HashMap::new()))
}

fn pending_key(path: &Path) -> String {
    path.to_string_lossy().to_lowercase()
}

/// The limit of one library and the way to its ledger.
#[derive(Debug, Clone)]
pub struct Budget {
    path: PathBuf,
    limit: u64,
}

impl Budget {
    /// A budget of `limit` bytes for the library at `library_root`.
    pub fn new(library_root: impl AsRef<Path>, limit: u64) -> Budget {
        Budget { path: library_root.as_ref().join(FILE_NAME), limit }
    }

    /// Reads `PLINTH_MAX_NEW_BYTES`. `Ok(None)` when it is unset or empty. A value that is not a
    /// plain number is an error, never "no limit": a typo must not switch the guard off.
    pub fn from_env(library_root: impl AsRef<Path>) -> Result<Option<Budget>, BudgetError> {
        Self::from_value(library_root, std::env::var(ENV).ok().as_deref())
    }

    /// Like [`from_env`](Self::from_env) with the value given.
    pub fn from_value(library_root: impl AsRef<Path>, value: Option<&str>) -> Result<Option<Budget>, BudgetError> {
        Ok(limit_from_value(value)?.map(|limit| Budget::new(library_root, limit)))
    }

    pub fn limit(&self) -> u64 {
        self.limit
    }

    pub fn ledger_path(&self) -> &Path {
        &self.path
    }

    /// Bytes counted so far (0 when there is no ledger yet).
    pub fn used(&self) -> Result<u64, BudgetError> {
        self.with_ledger(false, |l| (l.used_bytes, false))
    }

    pub fn remaining(&self) -> Result<u64, BudgetError> {
        Ok(self.limit.saturating_sub(self.used()?))
    }

    /// The paths this ledger charged, sorted, with the bytes it records for each (library-relative, as the cleanup reports them).
    pub fn charged_paths(&self) -> Result<Vec<(String, u64)>, BudgetError> {
        self.with_ledger(false, |l| (l.charged.iter().map(|(p, b)| (p.clone(), *b)).collect(), false))
    }

    /// Charged paths that are not on disk any more. Plinth did not delete them through a cleanup, so nothing was refunded: their
    /// bytes stay counted, because the ledger cannot tell what happened to them (a folder removed in Explorer, a rename an older
    /// build never recorded, a store link removed while a model still hardlinks those bytes). The cache page reports them once per
    /// cleanup and clears nothing; deleting `.budget.json` is the only way to drop them.
    pub fn dead_records(&self) -> Result<DeadRecords, BudgetError> {
        let Some(root) = self.root() else { return Ok(DeadRecords::default()) };
        let mut out = DeadRecords::default();
        for (key, bytes) in self.charged_paths()? {
            if !root.join(&key).exists() {
                out.count += 1;
                out.bytes = out.bytes.saturating_add(bytes);
                out.paths.push(key);
            }
        }
        Ok(out)
    }

    /// Plinth renamed a charged path (a finished conversion leaves its `….partial` folder for the folder it becomes): the charge
    /// record moves with it, in one ledger write, so a cleanup of the new path can still refund it and no record is left on a path
    /// that no longer exists. A record already on `to` is replaced: the rename replaced what was there. Returns the bytes moved
    /// (0 when `from` was never charged). Nothing is written when the ledger does not exist.
    pub fn rename_charged(&self, from: &Path, to: &Path) -> Result<u64, BudgetError> {
        let (Some(from_key), Some(to_key)) = (self.key_of(from), self.key_of(to)) else { return Ok(0) };
        if from_key == to_key || !self.path.exists() {
            return Ok(0);
        }
        self.with_ledger(true, |l| {
            let Some(bytes) = l.charged.remove(&from_key) else { return (0, false) };
            invalidate_claims_for_keys(l, &[from_key.as_str(), to_key.as_str()]);
            l.charged.remove(&to_key);
            l.charged.insert(to_key.clone(), bytes);
            (bytes, true)
        })
    }

    /// Atomically move a charged record from `from` to `to` only when `to`
    /// has no ledger record and `from` holds exactly `expected_bytes`, adding a
    /// unique ownership claim in the same locked ledger write. A pre-existing
    /// or concurrent target is never overwritten; a missing/partial source
    /// leaves the ledger untouched.
    pub fn claim_charge_transfer(
        &self,
        from: &Path,
        to: &Path,
        expected_bytes: u64,
    ) -> Result<ChargeClaim, ChargeClaimError> {
        let from_key = self.key_of(from).ok_or_else(|| ChargeClaimError::SourceMissing {
            key: from.display().to_string(),
        })?;
        let to_key = self.key_of(to).ok_or_else(|| ChargeClaimError::SourceMissing {
            key: to.display().to_string(),
        })?;
        if from_key == to_key {
            return Err(ChargeClaimError::SamePath { key: from_key });
        }
        if !self.path.exists() {
            return Err(ChargeClaimError::SourceMissing { key: from_key });
        }
        let token = next_claim_token();
        let result = self.with_ledger(true, |l| {
            if let Some(&existing) = l.charged.get(&to_key) {
                return (
                    Err(ChargeClaimError::TargetOccupied {
                        key: to_key.clone(),
                        bytes: existing,
                    }),
                    false,
                );
            }
            let Some(&found) = l.charged.get(&from_key) else {
                return (
                    Err(ChargeClaimError::SourceMissing {
                        key: from_key.clone(),
                    }),
                    false,
                );
            };
            if found != expected_bytes {
                return (
                    Err(ChargeClaimError::SourceMismatch {
                        key: from_key.clone(),
                        expected: expected_bytes,
                        found,
                    }),
                    false,
                );
            }
            let claim = ChargeClaim {
                token: token.clone(),
                from: from_key.clone(),
                to: to_key.clone(),
                bytes: found,
            };
            // Moving ownership through either endpoint invalidates any older
            // marker touching that key, so a stale claim can never reverse
            // into a later owner's same-sized occupancy.
            invalidate_claims_for_keys(l, &[from_key.as_str(), to_key.as_str()]);
            l.charged.remove(&from_key);
            l.charged.insert(to_key.clone(), found);
            l.claims.insert(token.clone(), claim.clone());
            (Ok(claim), true)
        })?;
        result
    }

    /// Atomically reverse one exact ownership claim: the persisted claim must
    /// still match token/source/target/bytes and the current target charge must
    /// still be that exact record, and the staging key must be free. Otherwise
    /// nothing is changed and a diagnostic error is returned.
    pub fn reverse_charge_claim(&self, claim: &ChargeClaim) -> Result<(), ChargeClaimError> {
        if !self.path.exists() {
            return Err(ChargeClaimError::ClaimLost {
                token: claim.token.clone(),
            });
        }
        let result = self.with_ledger(true, |l| {
            let owns = l.claims.get(&claim.token) == Some(claim)
                && l.charged.get(&claim.to) == Some(&claim.bytes);
            if !owns {
                return (
                    Err(ChargeClaimError::ClaimLost {
                        token: claim.token.clone(),
                    }),
                    false,
                );
            }
            if let Some(&existing) = l.charged.get(&claim.from) {
                return (
                    Err(ChargeClaimError::ReverseTargetOccupied {
                        token: claim.token.clone(),
                        key: claim.from.clone(),
                        bytes: existing,
                    }),
                    false,
                );
            }
            l.claims.remove(&claim.token);
            // Reversal moves a charge back through both endpoints too; clear
            // every older marker touching either side in the same lock.
            invalidate_claims_for_keys(l, &[claim.from.as_str(), claim.to.as_str()]);
            l.charged.remove(&claim.to);
            l.charged.insert(claim.from.clone(), claim.bytes);
            (Ok(()), true)
        })?;
        result
    }

    /// Remove the ownership marker after a package is published, keeping the
    /// destination charge. A missing/invalid claim is reported, never ignored.
    pub fn commit_charge_claim(&self, claim: &ChargeClaim) -> Result<(), ChargeClaimError> {
        if !self.path.exists() {
            return Err(ChargeClaimError::ClaimLost {
                token: claim.token.clone(),
            });
        }
        let result = self.with_ledger(true, |l| {
            let owns = l.claims.get(&claim.token) == Some(claim)
                && l.charged.get(&claim.to) == Some(&claim.bytes);
            if !owns {
                return (
                    Err(ChargeClaimError::ClaimLost {
                        token: claim.token.clone(),
                    }),
                    false,
                );
            }
            l.claims.remove(&claim.token);
            (Ok(()), true)
        })?;
        result
    }

    /// Persisted claims for explicit crash recovery and diagnostics.
    pub fn claims(&self) -> Result<Vec<ChargeClaim>, BudgetError> {
        self.with_ledger(false, |l| (l.claims.values().cloned().collect(), false))
    }

    /// The library root the charged paths are relative to (the folder the ledger sits in).
    fn root(&self) -> Option<&Path> {
        self.path.parent()
    }

    /// The ledger key of `path`: library-relative, `/` between parts, lower case (Windows paths are case-insensitive). `None`
    /// for a path outside the library, which no cleanup can delete from the library's cache and so nothing to remember.
    fn key_of(&self, path: &Path) -> Option<String> {
        let rel = path.strip_prefix(self.root()?).ok()?;
        let mut out = String::new();
        for part in rel.components() {
            let part = part.as_os_str().to_string_lossy().to_lowercase();
            if part.is_empty() || part == "." {
                continue;
            }
            if !out.is_empty() {
                out.push('/');
            }
            out.push_str(&part);
        }
        (!out.is_empty()).then_some(out)
    }

    /// Bytes Plinth deleted from the library are given back, but only those this ledger charged and only for paths the caller
    /// really deleted. `deleted` carries the paths and the bytes the disk gave back for each (`0` when another hardlink still
    /// holds them). A path that is not in the ledger's charged record (a file that was there before the ledger existed, an
    /// untracked store temp file, something another program wrote) gives nothing back, however much space its deletion freed.
    ///
    /// A charged path is refunded only for the bytes the disk really gave back and never below what the ledger still records for
    /// the other paths: the refund is the smaller of the charged bytes, the bytes the deletion freed, and the room the total has
    /// above the remaining charged paths. A path that freed less than it was charged (a conversion's temporary file already gone,
    /// a blob another hardlink still holds) is refunded what it freed, and the rest of its record stays, so nothing is refunded
    /// twice and nothing beyond what was charged. A folder a cleanup deleted covers the charged paths below it. Nothing is
    /// written when the ledger does not exist.
    pub fn give_back_deleted(&self, deleted: &[Deleted], what: &str) -> Result<Refund, BudgetError> {
        if deleted.is_empty() || !self.path.exists() {
            return Ok(Refund::default());
        }
        // A deleted folder also covers charged paths below it (a conversion folder holds the files it charged).
        let keys: Vec<(String, &Deleted)> = deleted.iter().filter_map(|d| self.key_of(&d.path).map(|k| (k, d))).collect();
        if keys.is_empty() {
            return Ok(Refund::default());
        }
        self.with_ledger(true, |l| {
            let mut refund = Refund::default();
            let mut charged_total = l.charged.values().fold(0u64, |a, b| a.saturating_add(*b));
            let mut changed_keys: Vec<String> = Vec::new();
            for (key, d) in &keys {
                let prefix = format!("{key}/");
                let matched: Vec<(String, u64)> = l
                    .charged
                    .iter()
                    .filter(|(p, _)| *p == key || p.starts_with(&prefix))
                    .map(|(p, b)| (p.clone(), *b))
                    .collect();
                if matched.is_empty() {
                    continue;
                }
                let recorded = matched.iter().fold(0u64, |a, (_, b)| a.saturating_add(*b));
                // What the total may lose: everything the ledger records for the paths that stay.
                let room = l.used_bytes.saturating_sub(charged_total.saturating_sub(recorded));
                let take = recorded.min(d.freed).min(room);
                if take == 0 {
                    continue;
                }
                l.used_bytes = l.used_bytes.saturating_sub(take);
                charged_total = charged_total.saturating_sub(take);
                refund.bytes = refund.bytes.saturating_add(take);
                let mut left = take;
                for (path, bytes) in matched {
                    if left == 0 {
                        break;
                    }
                    let off = bytes.min(left);
                    left -= off;
                    let after = bytes - off;
                    if off > 0 {
                        changed_keys.push(path.clone());
                    }
                    if after == 0 {
                        l.charged.remove(&path);
                        refund.paths.push(path);
                    } else {
                        l.charged.insert(path, after);
                    }
                }
            }
            if !changed_keys.is_empty() {
                let refs: Vec<&str> = changed_keys.iter().map(String::as_str).collect();
                invalidate_claims_for_keys(l, &refs);
            }
            if refund.bytes == 0 {
                return (refund, false);
            }
            let named = if refund.paths.len() == 1 { refund.paths[0].clone() } else { format!("{} paths", refund.paths.len()) };
            l.log.push(LogEntry { what: format!("{what}: {named}"), bytes: 0, at_unix: now_unix(), freed: refund.bytes });
            (refund, true)
        })
    }

    /// Refuses when `planned` new bytes do not fit, holds them back for steps of this process
    /// that start meanwhile, and returns the meter the step reports its writes to.
    pub fn begin(&self, what: &str, planned: u64) -> Result<Tally, BudgetError> {
        let key = pending_key(&self.path);
        // Hold the in-process map while checking, so two starting steps are checked one by one.
        let mut map = pending().lock().unwrap_or_else(|p| p.into_inner());
        let held = map.get(&key).copied().unwrap_or(0);
        let used = self.with_ledger(false, |l| (l.used_bytes, false))?;
        let remaining = self.limit.saturating_sub(used).saturating_sub(held);
        if planned > remaining {
            return Err(BudgetError::Exceeded {
                what: what.to_string(),
                needed: planned,
                used: used.saturating_add(held),
                limit: self.limit,
                remaining,
                ledger: self.path.display().to_string(),
            });
        }
        *map.entry(key).or_insert(0) += planned;
        Ok(Tally {
            budget: self.clone(),
            what: what.to_string(),
            st: Mutex::new(TallyState {
                written: 0,
                unflushed: 0,
                known_used: used,
                held: planned,
                closed: false,
                charged: BTreeMap::new(),
                unflushed_charged: BTreeMap::new(),
            }),
        })
    }

    /// [`begin`](Self::begin) without keeping the claim: only asks whether `planned` fits now.
    pub fn check(&self, what: &str, planned: u64) -> Result<(), BudgetError> {
        self.begin(what, planned).map(drop)
    }

    /// Runs `f` on the ledger under an exclusive lock; `f` returns its result and whether the
    /// ledger changed (then it is written back).
    ///
    /// With `create` false a missing ledger is read as empty and nothing is written, so a plain
    /// question ("does this fit?") leaves no file behind.
    fn with_ledger<T>(&self, create: bool, f: impl FnOnce(&mut Ledger) -> (T, bool)) -> Result<T, BudgetError> {
        let err = |reason: String| BudgetError::Ledger { path: self.path.display().to_string(), reason };
        if !create && !self.path.exists() {
            let mut empty = Ledger { version: 1, ..Ledger::default() };
            return Ok(f(&mut empty).0);
        }
        if let Some(p) = self.path.parent() {
            std::fs::create_dir_all(p).map_err(|e| err(e.to_string()))?;
        }
        let mut file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&self.path).map_err(|e| err(e.to_string()))?;
        file.lock().map_err(|e| err(format!("could not lock it: {e}")))?;
        let result = (|| {
            let mut text = String::new();
            file.read_to_string(&mut text).map_err(|e| err(e.to_string()))?;
            let mut ledger = if text.trim().is_empty() {
                Ledger { version: 1, ..Ledger::default() }
            } else {
                serde_json::from_str::<Ledger>(&text).map_err(|e| err(format!("it is not valid JSON ({e})")))?
            };
            let (out, dirty) = f(&mut ledger);
            if dirty {
                ledger.version = 1;
                if ledger.log.len() > LOG_KEEP {
                    let cut = ledger.log.len() - LOG_KEEP;
                    ledger.log.drain(..cut);
                }
                let body = serde_json::to_vec_pretty(&ledger).expect("ledger json");
                file.seek(SeekFrom::Start(0)).map_err(|e| err(e.to_string()))?;
                file.set_len(0).map_err(|e| err(e.to_string()))?;
                file.write_all(&body).map_err(|e| err(e.to_string()))?;
                file.flush().map_err(|e| err(e.to_string()))?;
            }
            Ok(out)
        })();
        let _ = file.unlock();
        result
    }
}

/// The limit `PLINTH_MAX_NEW_BYTES` names, read the one way every caller reads it: `Ok(None)` when the variable is unset or
/// empty, an error when it is not a plain number of bytes. The desktop app's guard uses this too, so a typo can never switch
/// the ceiling off in one place and not the other.
pub fn limit_from_env() -> Result<Option<u64>, BudgetError> {
    limit_from_value(std::env::var(ENV).ok().as_deref())
}

/// [`limit_from_env`] with the value given.
pub fn limit_from_value(value: Option<&str>) -> Result<Option<u64>, BudgetError> {
    let Some(v) = value.map(str::trim).filter(|v| !v.is_empty()) else { return Ok(None) };
    if !v.bytes().all(|b| b.is_ascii_digit()) {
        return Err(BudgetError::BadValue { value: v.to_string() });
    }
    v.parse::<u64>().map(Some).map_err(|_| BudgetError::BadValue { value: v.to_string() })
}

/// One path a cleanup deleted from the library, with the bytes the disk really gave back for it (`0` when another hardlink,
/// for example a model folder, still holds them).
pub struct Deleted {
    pub path: PathBuf,
    pub freed: u64,
}

/// What [`Budget::give_back_deleted`] took out of the ledger.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Refund {
    /// Bytes taken out of the total: only bytes this ledger charged for a path that is now gone.
    pub bytes: u64,
    /// The charged paths whose record was cleared (a path refunded only in part keeps what it still holds).
    pub paths: Vec<String>,
}

/// Charged paths of a ledger that are not on disk any more (see [`Budget::dead_records`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeadRecords {
    pub count: usize,
    /// Bytes those paths still count in the ledger. Nothing refunds them; the note in the cleanup reply says so.
    pub bytes: u64,
    /// The library-relative paths, sorted.
    pub paths: Vec<String>,
}

struct TallyState {
    /// Bytes this step has written (flushed or not).
    written: u64,
    /// Written bytes the ledger does not have yet.
    unflushed: u64,
    /// The ledger total at the last read.
    known_used: u64,
    /// Planned bytes still held back in the process map.
    held: u64,
    closed: bool,
    /// Bytes of this step charged to a path, in total (so [`Tally::refund`] can drop them again).
    charged: BTreeMap<String, u64>,
    /// The same that the ledger does not have yet.
    unflushed_charged: BTreeMap<String, u64>,
}

/// The accounting of one step. Safe to share between threads (`&self` everywhere).
pub struct Tally {
    budget: Budget,
    what: String,
    st: Mutex<TallyState>,
}

impl std::fmt::Debug for Tally {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tally").field("what", &self.what).field("limit", &self.budget.limit).finish()
    }
}

impl Tally {
    fn release_held(&self, st: &mut TallyState) {
        if st.held > 0 {
            let key = pending_key(&self.budget.path);
            let mut map = pending().lock().unwrap_or_else(|p| p.into_inner());
            if let Some(v) = map.get_mut(&key) {
                *v = v.saturating_sub(st.held);
                if *v == 0 {
                    map.remove(&key);
                }
            }
            st.held = 0;
        }
    }

    fn flush(&self, st: &mut TallyState) -> Result<u64, BudgetError> {
        let add = st.unflushed;
        let charges = std::mem::take(&mut st.unflushed_charged);
        let dirty = add > 0 || !charges.is_empty();
        let used = self.budget.with_ledger(dirty, |l| {
            l.used_bytes = l.used_bytes.saturating_add(add);
            add_charges(l, &charges);
            (l.used_bytes, dirty)
        })?;
        st.unflushed = 0;
        st.known_used = used;
        Ok(used)
    }

    /// Records that `bytes` of what this step wrote belong to `path` (a file it stored, or the folder it wrote into), so that a
    /// cleanup which deletes that path gives back exactly the bytes this ledger charged for it — and never a byte it did not
    /// charge. The bytes themselves are already part of [`wrote`](Self::wrote); this only remembers where they went. The record
    /// is written with the next flush of the ledger, and [`refund`](Self::refund) drops it again with the bytes.
    pub fn charge_path(&self, path: &Path, bytes: u64) -> Result<(), BudgetError> {
        if bytes == 0 {
            return Ok(());
        }
        let Some(key) = self.budget.key_of(path) else { return Ok(()) };
        let mut st = self.st.lock().unwrap_or_else(|p| p.into_inner());
        if st.closed {
            return Ok(());
        }
        let total = st.charged.get(&key).copied().unwrap_or(0).saturating_add(bytes);
        let pending = st.unflushed_charged.get(&key).copied().unwrap_or(0).saturating_add(bytes);
        st.charged.insert(key.clone(), total);
        st.unflushed_charged.insert(key, pending);
        Ok(())
    }

    /// [`Budget::rename_charged`] through the meter of the step that charged the path: what this step charged `from` moves to
    /// `to` as well, and is flushed first, so neither a later flush nor a [`refund`](Self::refund) can bring the old record back.
    /// A closed meter moves nothing (its charges are the ledger's already).
    pub fn rename_charged(&self, from: &Path, to: &Path) -> Result<u64, BudgetError> {
        let (Some(from_key), Some(to_key)) = (self.budget.key_of(from), self.budget.key_of(to)) else { return Ok(0) };
        if from_key == to_key {
            return Ok(0);
        }
        let mut st = self.st.lock().unwrap_or_else(|p| p.into_inner());
        if st.closed {
            return Ok(0);
        }
        self.flush(&mut st)?;
        if let Some(bytes) = st.charged.remove(&from_key) {
            st.charged.insert(to_key, bytes);
        }
        drop(st);
        self.budget.rename_charged(from, to)
    }

    /// Reports `n` bytes that were just written. Returns [`BudgetError::Overrun`] as soon as the
    /// ledger total passes the limit; the caller then stops, deletes its output and calls
    /// [`refund`](Self::refund).
    pub fn wrote(&self, n: u64) -> Result<(), BudgetError> {
        let mut st = self.st.lock().unwrap_or_else(|p| p.into_inner());
        st.written = st.written.saturating_add(n);
        st.unflushed = st.unflushed.saturating_add(n);
        // The claim shrinks as the bytes arrive in the ledger instead.
        let give = st.held.min(n);
        if give > 0 {
            st.held -= give;
            let key = pending_key(&self.budget.path);
            let mut map = pending().lock().unwrap_or_else(|p| p.into_inner());
            if let Some(v) = map.get_mut(&key) {
                *v = v.saturating_sub(give);
                if *v == 0 {
                    map.remove(&key);
                }
            }
        }
        let over_known = st.known_used.saturating_add(st.unflushed) > self.budget.limit;
        // Re-read the ledger more often the less room is left, so bytes that other processes wrote
        // are noticed before the limit is far behind us.
        let room = self.budget.limit.saturating_sub(st.known_used);
        let every = (room / 8).clamp(MIN_FLUSH_BYTES, FLUSH_BYTES);
        if over_known || st.unflushed >= every {
            let used = self.flush(&mut st)?;
            if used > self.budget.limit {
                return Err(BudgetError::Overrun {
                    what: self.what.clone(),
                    used,
                    limit: self.budget.limit,
                    ledger: self.budget.path.display().to_string(),
                });
            }
        }
        Ok(())
    }

    /// Bytes this step has reported.
    pub fn written(&self) -> u64 {
        self.st.lock().unwrap_or_else(|p| p.into_inner()).written
    }

    /// The step deleted everything it wrote: take those bytes back out of the ledger, and the charged record of the paths it
    /// wrote with them (so a later cleanup cannot refund bytes the step already gave back).
    pub fn refund(&self) {
        let mut st = self.st.lock().unwrap_or_else(|p| p.into_inner());
        let flushed = st.written.saturating_sub(st.unflushed);
        // Only what the ledger really has: the part still unflushed was never added, so it must not be taken off either.
        let mut applied = st.charged.clone();
        for (path, bytes) in &st.unflushed_charged {
            let left = applied.get(path).copied().unwrap_or(0).saturating_sub(*bytes);
            if left == 0 {
                applied.remove(path);
            } else {
                applied.insert(path.clone(), left);
            }
        }
        st.written = 0;
        st.unflushed = 0;
        st.charged.clear();
        st.unflushed_charged.clear();
        if flushed > 0 || !applied.is_empty() {
            if let Ok(used) = self.budget.with_ledger(true, |l| {
                let keys: Vec<&str> = applied.keys().map(String::as_str).collect();
                invalidate_claims_for_keys(l, &keys);
                l.used_bytes = l.used_bytes.saturating_sub(flushed);
                for (path, bytes) in &applied {
                    let left = l.charged.get(path).copied().unwrap_or(0).saturating_sub(*bytes);
                    if left == 0 {
                        l.charged.remove(path);
                    } else {
                        l.charged.insert(path.clone(), left);
                    }
                }
                (l.used_bytes, true)
            }) {
                st.known_used = used;
            }
        }
        self.release_held(&mut st);
        st.closed = true;
    }

    /// Adds the rest to the ledger, writes the log line and gives the claim back. Called by
    /// `Drop` as well, so a step that ends by `?` is still counted.
    pub fn finish(&self) -> Result<(), BudgetError> {
        let mut st = self.st.lock().unwrap_or_else(|p| p.into_inner());
        if st.closed {
            return Ok(());
        }
        st.closed = true;
        self.release_held(&mut st);
        let charges = std::mem::take(&mut st.unflushed_charged);
        if st.written == 0 && charges.is_empty() {
            return Ok(());
        }
        let (what, bytes, add) = (self.what.clone(), st.written, st.unflushed);
        let used = self.budget.with_ledger(true, |l| {
            l.used_bytes = l.used_bytes.saturating_add(add);
            add_charges(l, &charges);
            if bytes > 0 {
                l.log.push(LogEntry { what, bytes, at_unix: now_unix(), freed: 0 });
            }
            (l.used_bytes, true)
        })?;
        st.unflushed = 0;
        st.known_used = used;
        Ok(())
    }
}

impl Drop for Tally {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lib() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn value_parsing() {
        let d = lib();
        assert!(Budget::from_value(d.path(), None).unwrap().is_none());
        assert!(Budget::from_value(d.path(), Some("  ")).unwrap().is_none());
        assert_eq!(Budget::from_value(d.path(), Some("5000000000")).unwrap().unwrap().limit(), 5_000_000_000);
        assert_eq!(Budget::from_value(d.path(), Some("0")).unwrap().unwrap().limit(), 0);
        for bad in ["5GB", "-1", "1e9", "5_000", "5 000", "99999999999999999999999"] {
            assert!(matches!(Budget::from_value(d.path(), Some(bad)), Err(BudgetError::BadValue { .. })), "{bad}");
        }
    }

    #[test]
    fn a_plan_over_the_remaining_budget_is_refused_and_writes_no_ledger() {
        let d = lib();
        let b = Budget::new(d.path(), 1000);
        let e = b.begin("big file", 1001).unwrap_err();
        assert!(matches!(e, BudgetError::Exceeded { needed: 1001, remaining: 1000, limit: 1000, .. }), "{e}");
        assert!(e.to_string().contains("Nothing was written"));
        assert_eq!(b.used().unwrap(), 0);
        assert!(!d.path().join(FILE_NAME).exists(), "a refusal leaves no file behind");
        b.begin("exact", 1000).unwrap();
    }

    #[test]
    fn bytes_are_shared_between_runs_through_the_ledger_file() {
        let d = lib();
        let b = Budget::new(d.path(), 1000);
        {
            let m = b.begin("first", 600).unwrap();
            m.wrote(600).unwrap();
        }
        assert_eq!(b.used().unwrap(), 600);
        // a second run (new Budget value, as in a new process) sees them
        let b2 = Budget::new(d.path(), 1000);
        assert_eq!(b2.remaining().unwrap(), 400);
        assert!(matches!(b2.begin("second", 401), Err(BudgetError::Exceeded { remaining: 400, used: 600, .. })));
        let m = b2.begin("second", 400).unwrap();
        m.wrote(400).unwrap();
        drop(m);
        assert_eq!(b2.used().unwrap(), 1000);
        let text = std::fs::read_to_string(d.path().join(FILE_NAME)).unwrap();
        assert!(text.contains("\"used_bytes\": 1000") && text.contains("first") && text.contains("second"), "{text}");
    }

    /// The variable has one meaning: the bytes a library gained over every run. The desktop's guard reads it with the same
    /// parser, so a value that is not a number can never mean "no limit" in one place.
    #[test]
    fn the_limit_is_read_the_same_way_everywhere_and_a_typo_is_never_no_limit() {
        assert_eq!(limit_from_value(None).unwrap(), None);
        assert_eq!(limit_from_value(Some("")).unwrap(), None);
        assert_eq!(limit_from_value(Some("   ")).unwrap(), None);
        assert_eq!(limit_from_value(Some("5000000000")).unwrap(), Some(5_000_000_000));
        for bad in ["5GB", "-1", "1e9", "5_000", "0x10"] {
            assert!(matches!(limit_from_value(Some(bad)), Err(BudgetError::BadValue { .. })), "{bad}");
        }
        // the same answer through a budget, and a plan of a later run is held to the total of the earlier ones
        let d = lib();
        let first = Budget::from_value(d.path(), Some("1000")).unwrap().unwrap();
        first.begin("first run", 700).unwrap().wrote(700).unwrap();
        let second = Budget::from_value(d.path(), Some("1000")).unwrap().unwrap();
        assert!(matches!(second.begin("second run", 301), Err(BudgetError::Exceeded { remaining: 300, .. })));
    }

    /// A cleanup through Plinth gives the charged bytes back: deleting what was written must not spend the budget for ever.
    #[test]
    fn a_deleted_charged_path_leaves_the_ledger_and_a_second_cleanup_gives_nothing_more() {
        let d = lib();
        let b = Budget::new(d.path(), 1000);
        let folder = d.path().join("derived/basalt/pack-1");
        {
            let m = b.begin("derived folder", 600).unwrap();
            m.wrote(600).unwrap();
            m.charge_path(&folder, 600).unwrap();
        }
        assert_eq!(b.used().unwrap(), 600);
        let refund = b.give_back_deleted(&[Deleted { path: folder.clone(), freed: 600 }], "cache cleanup").unwrap();
        assert_eq!(refund.bytes, 600);
        assert_eq!(refund.paths, vec!["derived/basalt/pack-1".to_string()]);
        assert_eq!(b.used().unwrap(), 0);
        assert_eq!(b.remaining().unwrap(), 1000);
        // the room is really there again
        b.begin("same work again", 600).unwrap().wrote(600).unwrap();
        assert_eq!(b.used().unwrap(), 600);
        // a second cleanup of the same path has nothing charged for it any more
        assert_eq!(b.give_back_deleted(&[Deleted { path: folder, freed: 600 }], "cache cleanup").unwrap().bytes, 0);
        assert_eq!(b.used().unwrap(), 600);
        // an empty list and a cleanup with no room change nothing, and neither creates a ledger
        let other = lib();
        let none = Budget::new(other.path(), 1000);
        assert_eq!(none.give_back_deleted(&[], "nothing").unwrap().bytes, 0);
        assert_eq!(none.give_back_deleted(&[Deleted { path: other.path().join("store/tmp/x"), freed: 9 }], "nothing charged").unwrap().bytes, 0);
        assert!(!other.path().join(FILE_NAME).exists());
        let text = std::fs::read_to_string(d.path().join(FILE_NAME)).unwrap();
        assert!(text.contains("\"freed\""), "the ledger says what a deletion gave back: {text}");
    }

    /// Bytes that were never charged are never given back, however much space their deletion freed: files from before the
    /// ledger existed, untracked store temp files, and a charged blob that is still hardlinked somewhere else (nothing left the
    /// disk, so nothing goes back now; its record stays and is refunded when those bytes really leave).
    #[test]
    fn only_bytes_the_ledger_charged_for_deleted_paths_are_given_back() {
        let d = lib();
        let b = Budget::new(d.path(), 10_000);
        let charged = d.path().join("store/sha256/ab/abcd");
        let uncharged = d.path().join("store/sha256/cd/cdef");
        let tmp = d.path().join("store/tmp/leftover");
        let still_linked = d.path().join("store/sha256/ef/ef01");
        {
            let m = b.begin("a model", 4000).unwrap();
            m.wrote(4000).unwrap();
            m.charge_path(&charged, 1000).unwrap();
            m.charge_path(&still_linked, 1000).unwrap();
        }
        assert_eq!(b.used().unwrap(), 4000);
        let deleted = [
            Deleted { path: uncharged, freed: 2000 },
            Deleted { path: tmp, freed: 500 },
            Deleted { path: still_linked.clone(), freed: 0 },
            Deleted { path: charged.clone(), freed: 1000 },
        ];
        let refund = b.give_back_deleted(&deleted, "cache cleanup").unwrap();
        assert_eq!(refund.bytes, 1000, "only the charged blob whose bytes left the disk");
        assert_eq!(refund.paths, vec!["store/sha256/ab/abcd".to_string()]);
        assert_eq!(b.used().unwrap(), 3000);
        // the still-linked blob freed nothing, so its record stays; a later cleanup that frees it can still refund it, once
        assert_eq!(b.give_back_deleted(&[Deleted { path: still_linked.clone(), freed: 0 }], "still linked").unwrap().bytes, 0);
        assert_eq!(b.used().unwrap(), 3000);
        let again = b.give_back_deleted(&[Deleted { path: still_linked, freed: 1000 }], "the last link went").unwrap();
        assert_eq!((again.bytes, again.paths.len()), (1000, 1));
        assert_eq!(b.used().unwrap(), 2000);
        assert_eq!(b.give_back_deleted(&[Deleted { path: charged, freed: 1000 }], "again").unwrap().bytes, 0);
    }

    /// The refund never takes the total below 0 or below what the ledger still records, and a deleted folder covers the charged
    /// paths below it.
    #[test]
    fn a_refund_never_goes_below_zero_or_below_what_is_still_recorded() {
        let d = lib();
        let b = Budget::new(d.path(), 10_000);
        let folder = d.path().join("derived/strata/pack-1");
        {
            let m = b.begin("step one", 900).unwrap();
            m.wrote(900).unwrap();
            m.charge_path(&folder.join("a.bin"), 400).unwrap();
            m.charge_path(&folder.join("b.bin"), 500).unwrap();
        }
        // a second run charged nothing new but the ledger still counts it (a hardlinked copy)
        assert_eq!(b.used().unwrap(), 900);
        // the folder is deleted: both entries are below it and cover exactly what is counted
        let refund = b.give_back_deleted(&[Deleted { path: folder.clone(), freed: 5000 }], "cache cleanup").unwrap();
        assert_eq!(refund.bytes, 900);
        assert_eq!(b.used().unwrap(), 0);
        // a charge that was refunded by its step is not recorded any more
        let m = b.begin("failed step", 700).unwrap();
        m.wrote(700).unwrap();
        m.charge_path(&folder, 700).unwrap();
        m.refund();
        drop(m);
        assert_eq!(b.used().unwrap(), 0);
        assert_eq!(b.give_back_deleted(&[Deleted { path: folder.clone(), freed: 700 }], "cache cleanup").unwrap().bytes, 0);
        assert_eq!(b.used().unwrap(), 0);
        // a charge still in memory when the ledger was never flushed is dropped by refund as well
        let m = b.begin("failed step two", 300).unwrap();
        m.charge_path(&folder, 300).unwrap();
        m.refund();
        drop(m);
        assert_eq!(b.used().unwrap(), 0);
    }

    /// A path that freed less than it was charged (a conversion's temporary file was already gone) is refunded what it freed; the
    /// rest of its record stays and can be refunded when those bytes really leave; the same bytes are never refunded twice.
    #[test]
    fn a_partly_freed_path_is_refunded_in_part_and_never_twice() {
        let d = lib();
        let b = Budget::new(d.path(), 10_000);
        let folder = d.path().join("derived/basalt/pack-2.partial");
        {
            let m = b.begin("a conversion", 700).unwrap();
            m.wrote(700).unwrap();
            m.charge_path(&folder, 700).unwrap();
        }
        let first = b.give_back_deleted(&[Deleted { path: folder.clone(), freed: 300 }], "cache cleanup").unwrap();
        assert_eq!(first.bytes, 300);
        assert!(first.paths.is_empty(), "the record keeps the 400 those bytes still cover");
        assert_eq!(b.used().unwrap(), 400);
        assert_eq!(b.give_back_deleted(&[Deleted { path: folder.clone(), freed: 0 }], "again").unwrap().bytes, 0);
        assert_eq!(b.used().unwrap(), 400);
        let rest = b.give_back_deleted(&[Deleted { path: folder.clone(), freed: 400 }], "the rest went").unwrap();
        assert_eq!((rest.bytes, rest.paths.len()), (400, 1));
        assert_eq!(b.used().unwrap(), 0);
        assert_eq!(b.give_back_deleted(&[Deleted { path: folder, freed: 700 }], "again").unwrap().bytes, 0);
        assert_eq!(b.used().unwrap(), 0);
    }

    /// The charged record never claims more than the total counts, so a refund can never take the total below what is still recorded.
    #[test]
    fn a_charge_never_makes_the_record_larger_than_the_total() {
        let d = lib();
        let b = Budget::new(d.path(), 10_000);
        let p = d.path().join("store/sha256/aa/aaaa");
        {
            let m = b.begin("a small step", 100).unwrap();
            m.wrote(100).unwrap();
            // more than this ledger ever charged for it (a resume from a part written before the ledger existed)
            m.charge_path(&p, 5000).unwrap();
        }
        assert_eq!(b.used().unwrap(), 100);
        let refund = b.give_back_deleted(&[Deleted { path: p, freed: 5000 }], "cache cleanup").unwrap();
        assert_eq!(refund.bytes, 100, "the ledger gives back only what it counted");
        assert_eq!(b.used().unwrap(), 0);
    }

    /// A rename of a charged folder moves the record in one ledger write: the bytes stay counted, the old path keeps nothing, and a
    /// cleanup of the new path can refund them (this is the conversion stamp step's `….partial` -> final rename).
    #[test]
    fn a_rename_moves_the_charge_record_to_the_new_path() {
        let d = lib();
        let b = Budget::new(d.path(), 10_000);
        let partial = d.path().join("derived/strata/pack-1.partial");
        let final_dir = d.path().join("derived/strata/pack-1");
        std::fs::create_dir_all(&final_dir).unwrap();
        {
            let m = b.begin("a conversion", 900).unwrap();
            m.wrote(900).unwrap();
            m.charge_path(&partial, 900).unwrap();
        }
        assert_eq!(b.charged_paths().unwrap(), vec![("derived/strata/pack-1.partial".to_string(), 900)]);
        assert_eq!(b.rename_charged(&partial, &final_dir).unwrap(), 900);
        assert_eq!(b.used().unwrap(), 900, "a rename moves bytes, it does not change the total");
        assert_eq!(b.charged_paths().unwrap(), vec![("derived/strata/pack-1".to_string(), 900)]);
        assert_eq!(b.dead_records().unwrap().count, 0);
        // back and forth, as a reopened folder does, and a record already on the destination is replaced
        assert_eq!(b.rename_charged(&final_dir, &partial).unwrap(), 900);
        assert_eq!(b.rename_charged(&partial, &final_dir).unwrap(), 900);
        assert_eq!(b.charged_paths().unwrap().len(), 1);
        // renaming a path that was never charged writes nothing
        assert_eq!(b.rename_charged(&d.path().join("derived/other"), &d.path().join("derived/other2")).unwrap(), 0);
        // the cleanup of the final folder is refunded from the moved record
        let r = b.give_back_deleted(&[Deleted { path: final_dir, freed: 900 }], "cache cleanup").unwrap();
        assert_eq!((r.bytes, b.used().unwrap()), (900, 0));
    }

    /// A charged path that disappeared without Plinth deleting it stays counted and is reported, so a total that does not go down
    /// has a visible reason; a cleanup of a live folder still refunds only what it deleted.
    #[test]
    fn a_dead_record_is_reported_and_stays_counted() {
        let d = lib();
        let b = Budget::new(d.path(), 10_000);
        let live = d.path().join("derived/strata/live.partial");
        let gone = d.path().join("derived/strata/gone.partial");
        std::fs::create_dir_all(&live).unwrap();
        std::fs::create_dir_all(&gone).unwrap();
        {
            let m = b.begin("a conversion", 150).unwrap();
            m.wrote(150).unwrap();
            m.charge_path(&live, 100).unwrap();
            m.charge_path(&gone, 50).unwrap();
        }
        std::fs::remove_dir_all(&gone).unwrap();
        let dead = b.dead_records().unwrap();
        assert_eq!((dead.count, dead.bytes), (1, 50));
        assert_eq!(dead.paths, vec!["derived/strata/gone.partial".to_string()]);
        assert_eq!(b.used().unwrap(), 150, "a dead record stays counted");
        let r = b.give_back_deleted(&[Deleted { path: live, freed: 700 }], "cache cleanup").unwrap();
        assert_eq!(r.bytes, 100);
        assert_eq!(b.used().unwrap(), 50);
        assert_eq!(b.dead_records().unwrap().count, 1, "the dead one is still there");
    }

    #[test]
    fn writing_past_the_limit_stops_at_once_and_a_refund_takes_the_bytes_back() {
        let d = lib();
        let b = Budget::new(d.path(), 1000);
        // the estimate was 400 but the step writes more
        let m = b.begin("liar", 400).unwrap();
        let mut res = Ok(());
        let mut sent = 0;
        while res.is_ok() && sent < 5000 {
            res = m.wrote(100);
            sent += 100;
        }
        let e = res.unwrap_err();
        assert!(matches!(e, BudgetError::Overrun { .. }), "{e}");
        assert!(sent <= 1100, "stopped late: {sent}");
        assert!(b.used().unwrap() > 1000);
        m.refund();
        assert_eq!(b.used().unwrap(), 0);
        // nothing left to give back at drop
        drop(m);
        assert_eq!(b.used().unwrap(), 0);
    }

    #[test]
    fn planned_bytes_of_running_steps_are_held_back() {
        let d = lib();
        let b = Budget::new(d.path(), 1000);
        let a = b.begin("a", 700).unwrap();
        let e = b.begin("b", 400).unwrap_err();
        assert!(matches!(e, BudgetError::Exceeded { remaining: 300, .. }), "{e}");
        drop(a);
        b.begin("b", 400).unwrap();
    }

    #[test]
    fn a_damaged_ledger_is_an_error_not_no_limit() {
        let d = lib();
        std::fs::write(d.path().join(FILE_NAME), b"{broken").unwrap();
        let b = Budget::new(d.path(), 1000);
        assert!(matches!(b.begin("x", 1), Err(BudgetError::Ledger { .. })));
        assert!(matches!(b.used(), Err(BudgetError::Ledger { .. })));
    }

    #[test]
    fn a_zero_limit_allows_nothing() {
        let d = lib();
        let b = Budget::new(d.path(), 0);
        assert!(b.begin("x", 1).is_err());
        b.begin("nothing", 0).unwrap();
    }

    #[test]
    fn two_threads_share_the_room() {
        let d = lib();
        let b = Budget::new(d.path(), 10_000);
        let hs: Vec<_> = (0..4)
            .map(|_| {
                let b = b.clone();
                std::thread::spawn(move || {
                    let m = b.begin("t", 1000).unwrap();
                    for _ in 0..10 {
                        m.wrote(100).unwrap();
                    }
                })
            })
            .collect();
        for h in hs {
            h.join().unwrap();
        }
        assert_eq!(b.used().unwrap(), 4000);
    }

    fn charge_test_path(budget: &Budget, path: &Path, bytes: u64) {
        let tally = budget.begin("test charge path", bytes).unwrap();
        tally.wrote(bytes).unwrap();
        tally.charge_path(path, bytes).unwrap();
        tally.finish().unwrap();
    }

    fn wait_for_file(path: &Path) {
        for _ in 0..3000 {
            if path.exists() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("timed out waiting for {}", path.display());
    }

    /// Publish a worker result only after the complete bytes are written and
    /// synced, so a parent that waits for the final path never observes an
    /// empty or partially written file.
    fn write_worker_result(path: &Path, text: &str) {
        use std::io::Write as _;
        let file_name = path.file_name().unwrap().to_string_lossy();
        let tmp = path.with_file_name(format!("{file_name}.tmp-{}", std::process::id()));
        {
            let mut file = std::fs::File::create(&tmp).unwrap();
            file.write_all(text.as_bytes()).unwrap();
            file.sync_all().unwrap();
        }
        std::fs::rename(&tmp, path).unwrap();
    }

    fn spawn_claim_worker(mode: &str, envs: &[(&str, String)]) -> std::process::Child {
        let exe = std::env::current_exe().unwrap();
        let mut command = std::process::Command::new(exe);
        command
            .args(["--ignored", "--nocapture", "claim_process_worker"])
            .env("PLINTH_CLAIM_WORKER", mode)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        for (key, value) in envs {
            command.env(key, value);
        }
        command.spawn().unwrap()
    }

    #[test]
    #[ignore]
    fn claim_process_worker() {
        let mode = match std::env::var("PLINTH_CLAIM_WORKER") {
            Ok(value) => value,
            Err(_) => return,
        };
        let library = PathBuf::from(std::env::var("PLINTH_CLAIM_LIB").unwrap());
        let limit: u64 = std::env::var("PLINTH_CLAIM_LIMIT")
            .unwrap()
            .parse()
            .unwrap();
        let result_file = PathBuf::from(std::env::var("PLINTH_CLAIM_RESULT").unwrap());
        let budget = Budget::new(&library, limit);
        match mode.as_str() {
            "claim" => {
                let barrier = PathBuf::from(std::env::var("PLINTH_CLAIM_BARRIER").unwrap());
                wait_for_file(&barrier);
                let from = PathBuf::from(std::env::var("PLINTH_CLAIM_FROM").unwrap());
                let to = PathBuf::from(std::env::var("PLINTH_CLAIM_TO").unwrap());
                let bytes: u64 = std::env::var("PLINTH_CLAIM_BYTES")
                    .unwrap()
                    .parse()
                    .unwrap();
                let outcome = match budget.claim_charge_transfer(&from, &to, bytes) {
                    Ok(claim) => format!("ok {}", claim.token()),
                    Err(error) => format!("err {error:?}"),
                };
                write_worker_result(&result_file, &outcome);
            }
            "claim_wait" => {
                let from = PathBuf::from(std::env::var("PLINTH_CLAIM_FROM").unwrap());
                let to = PathBuf::from(std::env::var("PLINTH_CLAIM_TO").unwrap());
                let bytes: u64 = std::env::var("PLINTH_CLAIM_BYTES")
                    .unwrap()
                    .parse()
                    .unwrap();
                let claim = budget.claim_charge_transfer(&from, &to, bytes).unwrap();
                write_worker_result(&result_file, &format!("claimed {}", claim.token()));
                loop {
                    std::thread::sleep(std::time::Duration::from_millis(200));
                }
            }
            "reverse" => {
                let outcome = match budget.claims().unwrap().first() {
                    Some(claim) => match budget.reverse_charge_claim(claim) {
                        Ok(()) => "ok".to_string(),
                        Err(error) => format!("err {error:?}"),
                    },
                    None => "none".to_string(),
                };
                write_worker_result(&result_file, &outcome);
            }
            "commit" => {
                let outcome = match budget.claims().unwrap().first() {
                    Some(claim) => match budget.commit_charge_claim(claim) {
                        Ok(()) => "ok".to_string(),
                        Err(error) => format!("err {error:?}"),
                    },
                    None => "none".to_string(),
                };
                write_worker_result(&result_file, &outcome);
            }
            "chain_reuse" => {
                let a = library.join("a");
                let x = library.join("x");
                let b = library.join("b");
                let c = library.join("c");
                charge_test_path(&budget, &a, 500);
                charge_test_path(&budget, &x, 500);
                let first = budget.claim_charge_transfer(&a, &b, 500).unwrap();
                let second = budget.claim_charge_transfer(&b, &c, 500).unwrap();
                let third = budget.claim_charge_transfer(&x, &b, 500).unwrap();
                let ledger = library.join(FILE_NAME);
                let before = std::fs::read(&ledger).unwrap();
                let stale = budget.reverse_charge_claim(&first);
                let unchanged = std::fs::read(&ledger).unwrap() == before;
                let tokens: Vec<String> = budget
                    .claims()
                    .unwrap()
                    .into_iter()
                    .map(|claim| claim.token().to_string())
                    .collect();
                let outcome = format!(
                    "stale={stale:?};unchanged={unchanged};tokens={tokens:?};first={};second={};third={};charged={:?}",
                    first.token(),
                    second.token(),
                    third.token(),
                    budget.charged_paths().unwrap()
                );
                write_worker_result(&result_file, &outcome);
            }
            other => panic!("unknown claim worker mode {other}"),
        }
    }

    #[test]
    fn charge_claims_roundtrip_with_legacy_ledger_and_refuse_occupied_target() {
        let d = lib();
        let library = d.path();
        let stage = library.join("stage/payload");
        let dest = library.join("installed/root");
        let legacy = serde_json::json!({
            "version": 1,
            "used_bytes": 300,
            "charged": {"stage/payload": 300},
            "log": [{"what": "legacy", "bytes": 300, "at_unix": 1}]
        });
        let ledger = library.join(FILE_NAME);
        std::fs::write(&ledger, serde_json::to_vec_pretty(&legacy).unwrap()).unwrap();
        let budget = Budget::new(library, 10_000);
        assert_eq!(budget.used().unwrap(), 300);
        assert!(budget.claims().unwrap().is_empty());
        let claim = budget.claim_charge_transfer(&stage, &dest, 300).unwrap();
        assert_eq!(budget.claims().unwrap(), vec![claim.clone()]);
        assert_eq!(
            budget.charged_paths().unwrap(),
            vec![("installed/root".to_string(), 300)]
        );
        assert_eq!(budget.used().unwrap(), 300);

        // Simulate an old reader/writer: it parses the new JSON, keeps the old
        // fields, and writes the ledger without the optional claims field.
        let mut new_value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&ledger).unwrap()).unwrap();
        assert!(new_value.get("claims").is_some());
        new_value.as_object_mut().unwrap().remove("claims");
        let old_text = serde_json::to_vec_pretty(&new_value).unwrap();
        std::fs::write(&ledger, &old_text).unwrap();

        let reopened = Budget::new(library, 10_000);
        assert!(reopened.claims().unwrap().is_empty());
        assert_eq!(reopened.used().unwrap(), 300);
        assert_eq!(
            reopened.charged_paths().unwrap(),
            vec![("installed/root".to_string(), 300)]
        );
        assert_eq!(
            reopened.reverse_charge_claim(&claim),
            Err(ChargeClaimError::ClaimLost {
                token: claim.token.clone()
            })
        );
        assert_eq!(
            reopened.commit_charge_claim(&claim),
            Err(ChargeClaimError::ClaimLost {
                token: claim.token.clone()
            })
        );
        assert_eq!(std::fs::read(&ledger).unwrap(), old_text);
        assert_eq!(reopened.used().unwrap(), 300);
        assert_eq!(
            reopened.charged_paths().unwrap(),
            vec![("installed/root".to_string(), 300)]
        );

        // A pre-existing charged target is refused atomically and untouched.
        let occupied = serde_json::json!({
            "version": 1,
            "used_bytes": 800,
            "charged": {"stage2": 400, "occupied-dest": 400},
            "log": []
        });
        std::fs::write(&ledger, serde_json::to_vec_pretty(&occupied).unwrap()).unwrap();
        let before = std::fs::read(&ledger).unwrap();
        let with_occupied = Budget::new(library, 10_000);
        assert_eq!(
            with_occupied.claim_charge_transfer(
                &library.join("stage2"),
                &library.join("occupied-dest"),
                400
            ),
            Err(ChargeClaimError::TargetOccupied {
                key: "occupied-dest".into(),
                bytes: 400
            })
        );
        assert_eq!(std::fs::read(&ledger).unwrap(), before);
        assert_eq!(
            with_occupied.charged_paths().unwrap(),
            vec![
                ("occupied-dest".to_string(), 400),
                ("stage2".to_string(), 400)
            ]
        );
        assert_eq!(with_occupied.used().unwrap(), 800);
    }

    #[test]
    fn claim_reversal_requires_ownership_and_rejects_same_amount_replacement() {
        let d = lib();
        let library = d.path();
        let budget = Budget::new(library, 10_000);
        let stage = library.join("stage");
        let dest = library.join("dest");
        let other = library.join("other");
        charge_test_path(&budget, &stage, 500);
        let claim = budget.claim_charge_transfer(&stage, &dest, 500).unwrap();
        assert_eq!(budget.claims().unwrap(), vec![claim.clone()]);
        assert_eq!(budget.charged_paths().unwrap(), vec![("dest".to_string(), 500)]);

        let tampered = [
            ChargeClaim {
                token: "wrong-token".into(),
                ..claim.clone()
            },
            ChargeClaim {
                from: "other".into(),
                ..claim.clone()
            },
            ChargeClaim {
                to: "other-dest".into(),
                ..claim.clone()
            },
            ChargeClaim {
                bytes: 499,
                ..claim.clone()
            },
        ];
        let before = std::fs::read(library.join(FILE_NAME)).unwrap();
        for bad in tampered {
            assert!(matches!(
                budget.reverse_charge_claim(&bad),
                Err(ChargeClaimError::ClaimLost { .. })
            ));
            assert!(matches!(
                budget.commit_charge_claim(&bad),
                Err(ChargeClaimError::ClaimLost { .. })
            ));
            assert_eq!(budget.used().unwrap(), 500);
            assert_eq!(
                budget.charged_paths().unwrap(),
                vec![("dest".to_string(), 500)]
            );
            assert_eq!(budget.claims().unwrap(), vec![claim.clone()]);
            assert_eq!(std::fs::read(library.join(FILE_NAME)).unwrap(), before);
        }

        // A concurrent writer replaces dest with the same amount through the
        // existing rename_charged API. Its caller-visible return/charged
        // semantics stay unchanged, while the affected claim is invalidated.
        charge_test_path(&budget, &other, 500);
        assert_eq!(budget.used().unwrap(), 1000);
        assert_eq!(budget.rename_charged(&other, &dest).unwrap(), 500);
        assert_eq!(
            budget.charged_paths().unwrap(),
            vec![("dest".to_string(), 500)]
        );
        assert!(budget.claims().unwrap().is_empty());
        let after_replace = std::fs::read(library.join(FILE_NAME)).unwrap();
        assert_eq!(
            budget.reverse_charge_claim(&claim),
            Err(ChargeClaimError::ClaimLost {
                token: claim.token.clone()
            })
        );
        assert_eq!(
            std::fs::read(library.join(FILE_NAME)).unwrap(),
            after_replace
        );
        assert_eq!(
            budget.charged_paths().unwrap(),
            vec![("dest".to_string(), 500)]
        );
        let refund = budget
            .give_back_deleted(
                &[Deleted {
                    path: dest.clone(),
                    freed: 500,
                }],
                "cleanup replacement",
            )
            .unwrap();
        assert_eq!(refund.bytes, 500);
        let repeated = budget
            .give_back_deleted(
                &[Deleted {
                    path: dest.clone(),
                    freed: 500,
                }],
                "repeat cleanup",
            )
            .unwrap();
        assert_eq!(repeated.bytes, 0);
        assert!(budget.claims().unwrap().is_empty());
    }

    #[test]
    fn claim_reverse_target_and_ledger_failures_are_diagnosable_and_preserve_evidence() {
        let d = lib();
        let library = d.path();
        let budget = Budget::new(library, 10_000);
        let stage = library.join("stage");
        let dest = library.join("dest");
        let ledger = library.join(FILE_NAME);
        charge_test_path(&budget, &stage, 700);
        let claim = budget.claim_charge_transfer(&stage, &dest, 700).unwrap();

        // Simulate stale/foreign charged record at staging while claim remains.
        let mut value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&ledger).unwrap()).unwrap();
        value["charged"]["stage"] = serde_json::json!(50);
        std::fs::write(&ledger, serde_json::to_vec_pretty(&value).unwrap()).unwrap();
        let before = std::fs::read(&ledger).unwrap();
        assert_eq!(
            budget.reverse_charge_claim(&claim),
            Err(ChargeClaimError::ReverseTargetOccupied {
                token: claim.token.clone(),
                key: "stage".into(),
                bytes: 50
            })
        );
        assert_eq!(std::fs::read(&ledger).unwrap(), before);
        assert_eq!(budget.claims().unwrap(), vec![claim.clone()]);

        // Restore a clean claim, then sabotage the ledger path itself: reversal
        // must fail with a diagnostic and leave the backup evidence intact.
        let d2 = lib();
        let library2 = d2.path();
        let ledger2 = library2.join(FILE_NAME);
        let budget2 = Budget::new(library2, 10_000);
        let stage2 = library2.join("stage");
        let dest2 = library2.join("dest");
        charge_test_path(&budget2, &stage2, 700);
        let claim2 = budget2.claim_charge_transfer(&stage2, &dest2, 700).unwrap();
        let backup = library2.join("ledger.backup");
        std::fs::rename(&ledger2, &backup).unwrap();
        let backup_bytes = std::fs::read(&backup).unwrap();
        std::fs::create_dir(&ledger2).unwrap();
        let failed = Budget::new(library2, 10_000)
            .reverse_charge_claim(&claim2)
            .unwrap_err();
        assert!(matches!(failed, ChargeClaimError::Budget(BudgetError::Ledger { .. })), "{failed}");
        assert_eq!(std::fs::read(&backup).unwrap(), backup_bytes);
        std::fs::remove_dir(&ledger2).unwrap();
        std::fs::rename(&backup, &ledger2).unwrap();
        budget2.reverse_charge_claim(&claim2).unwrap();
        assert!(budget2.claims().unwrap().is_empty());
        assert_eq!(
            budget2.charged_paths().unwrap(),
            vec![("stage".to_string(), 700)]
        );

        // A corrupted/truncated ledger returns Ledger errors and keeps bytes.
        let broken = b"{broken";
        std::fs::write(&ledger, broken).unwrap();
        let corrupt_budget = Budget::new(library, 10_000);
        assert!(matches!(
            corrupt_budget.claim_charge_transfer(&stage, &dest, 700),
            Err(ChargeClaimError::Budget(BudgetError::Ledger { .. }))
        ));
        assert!(matches!(
            corrupt_budget.reverse_charge_claim(&claim),
            Err(ChargeClaimError::Budget(BudgetError::Ledger { .. }))
        ));
        assert!(matches!(
            corrupt_budget.claims(),
            Err(BudgetError::Ledger { .. })
        ));
        assert_eq!(std::fs::read(&ledger).unwrap(), broken);
    }

    #[test]
    fn claim_success_cleanup_and_repeated_cycles_are_bounded() {
        let d = lib();
        let library = d.path();
        let budget = Budget::new(library, 100_000);
        for cycle in 0..70u64 {
            let stage = library.join(format!("stage-{cycle}"));
            let dest = library.join(format!("dest-{cycle}"));
            charge_test_path(&budget, &stage, 100);
            let claim = budget
                .claim_charge_transfer(&stage, &dest, 100)
                .unwrap();
            budget.commit_charge_claim(&claim).unwrap();
            assert!(budget.claims().unwrap().is_empty());
            let refund = budget
                .give_back_deleted(
                    &[Deleted {
                        path: dest.clone(),
                        freed: 100,
                    }],
                    "test cleanup",
                )
                .unwrap();
            assert_eq!(refund.bytes, 100);
            assert_eq!(budget.used().unwrap(), 0);

            charge_test_path(&budget, &stage, 100);
            let claim = budget
                .claim_charge_transfer(&stage, &dest, 100)
                .unwrap();
            budget.reverse_charge_claim(&claim).unwrap();
            assert_eq!(
                budget.charged_paths().unwrap(),
                vec![(format!("stage-{cycle}"), 100)]
            );
            let refund = budget
                .give_back_deleted(
                    &[Deleted {
                        path: stage.clone(),
                        freed: 100,
                    }],
                    "test cleanup reverse",
                )
                .unwrap();
            assert_eq!(refund.bytes, 100);
            assert!(budget.claims().unwrap().is_empty());
            assert_eq!(budget.used().unwrap(), 0);
            assert!(budget.charged_paths().unwrap().is_empty());
        }
        let ledger = library.join(FILE_NAME);
        let text = std::fs::read_to_string(&ledger).unwrap();
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert!(value.get("claims").is_none());
        assert!(value["log"].as_array().unwrap().len() <= LOG_KEEP);
        assert!(text.len() < 20_000, "ledger grew unexpectedly: {} bytes", text.len());
        assert_eq!(
            budget
                .give_back_deleted(
                    &[Deleted {
                        path: library.join("not-charged"),
                        freed: 1000
                    }],
                    "repeat cleanup"
                )
                .unwrap()
                .bytes,
            0
        );
        assert!(budget.claims().unwrap().is_empty());
        assert_eq!(budget.used().unwrap(), 0);
    }

    #[test]
    fn real_process_claims_compete_and_recover_after_kill() {
        // Two real child processes race for the same target through the OS
        // file lock on a persistent temp library.
        let d = lib();
        let library = d.path();
        let budget = Budget::new(library, 100_000);
        let src_a = library.join("src-a");
        let src_b = library.join("src-b");
        let dest = library.join("dest");
        std::fs::write(&src_a, vec![1u8; 250]).unwrap();
        std::fs::write(&src_b, vec![2u8; 250]).unwrap();
        charge_test_path(&budget, &src_a, 250);
        charge_test_path(&budget, &src_b, 250);
        let results = library.join("results");
        std::fs::create_dir_all(&results).unwrap();
        let barrier = library.join("barrier");
        let result_a = results.join("a.txt");
        let result_b = results.join("b.txt");
        let common = |result: &Path, from: &Path| -> Vec<(&'static str, String)> {
            vec![
                ("PLINTH_CLAIM_LIB", library.display().to_string()),
                ("PLINTH_CLAIM_LIMIT", "100000".into()),
                ("PLINTH_CLAIM_RESULT", result.display().to_string()),
                ("PLINTH_CLAIM_BARRIER", barrier.display().to_string()),
                ("PLINTH_CLAIM_FROM", from.display().to_string()),
                ("PLINTH_CLAIM_TO", dest.display().to_string()),
                ("PLINTH_CLAIM_BYTES", "250".into()),
            ]
        };
        let env_a = common(&result_a, &src_a);
        let env_b = common(&result_b, &src_b);
        let mut child_a = spawn_claim_worker("claim", &env_a);
        let mut child_b = spawn_claim_worker("claim", &env_b);
        std::fs::write(&barrier, b"go").unwrap();
        wait_for_file(&result_a);
        wait_for_file(&result_b);
        assert!(child_a.wait().unwrap().success());
        assert!(child_b.wait().unwrap().success());
        let out_a = std::fs::read_to_string(&result_a).unwrap();
        let out_b = std::fs::read_to_string(&result_b).unwrap();
        let outcomes = [out_a, out_b];
        let successes: Vec<_> = outcomes
            .iter()
            .filter(|line| line.starts_with("ok "))
            .collect();
        let occupied: Vec<_> = outcomes
            .iter()
            .filter(|line| line.contains("TargetOccupied"))
            .collect();
        assert_eq!(successes.len(), 1, "{outcomes:?}");
        assert_eq!(occupied.len(), 1, "{outcomes:?}");
        let reopened = Budget::new(library, 100_000);
        let claims = reopened.claims().unwrap();
        assert_eq!(claims.len(), 1);
        assert_eq!(successes[0].trim(), format!("ok {}", claims[0].token()));
        assert_eq!(reopened.used().unwrap(), 500);
        assert_eq!(
            reopened.charged_paths().unwrap(),
            vec![
                ("dest".to_string(), 250),
                (
                    if claims[0].from_key() == "src-a" { "src-b" } else { "src-a" }.to_string(),
                    250
                )
            ]
        );
        let reverse_result = results.join("reverse.txt");
        let mut reverse_child = spawn_claim_worker(
            "reverse",
            &[
                ("PLINTH_CLAIM_LIB", library.display().to_string()),
                ("PLINTH_CLAIM_LIMIT", "100000".into()),
                ("PLINTH_CLAIM_RESULT", reverse_result.display().to_string()),
            ],
        );
        wait_for_file(&reverse_result);
        assert!(reverse_child.wait().unwrap().success());
        assert_eq!(std::fs::read_to_string(&reverse_result).unwrap(), "ok");
        let restored = Budget::new(library, 100_000);
        assert!(restored.claims().unwrap().is_empty());
        assert_eq!(restored.used().unwrap(), 500);
        assert_eq!(
            restored.charged_paths().unwrap(),
            vec![
                ("src-a".to_string(), 250),
                ("src-b".to_string(), 250)
            ]
        );
        std::fs::remove_file(&src_a).unwrap();
        std::fs::remove_file(&src_b).unwrap();
        assert_eq!(
            restored
                .give_back_deleted(
                    &[
                        Deleted { path: src_a.clone(), freed: 250 },
                        Deleted { path: src_b.clone(), freed: 250 }
                    ],
                    "cleanup sources"
                )
                .unwrap()
                .bytes,
            500
        );
        assert_eq!(restored.used().unwrap(), 0);
        assert!(restored.claims().unwrap().is_empty());

        // Real abrupt kill after a claim: a fresh process reopens the ledger,
        // sees the persisted claim, and recovers via an explicit reverse.
        let d2 = lib();
        let library2 = d2.path();
        let budget2 = Budget::new(library2, 100_000);
        let stage = library2.join("stage");
        let dest2 = library2.join("installed/root");
        std::fs::write(&stage, vec![3u8; 700]).unwrap();
        charge_test_path(&budget2, &stage, 700);
        let claimed_file = library2.join("claimed.txt");
        let env_kill = [
            ("PLINTH_CLAIM_LIB", library2.display().to_string()),
            ("PLINTH_CLAIM_LIMIT", "100000".into()),
            ("PLINTH_CLAIM_RESULT", claimed_file.display().to_string()),
            ("PLINTH_CLAIM_FROM", stage.display().to_string()),
            ("PLINTH_CLAIM_TO", dest2.display().to_string()),
            ("PLINTH_CLAIM_BYTES", "700".into()),
        ];
        let mut killed = spawn_claim_worker("claim_wait", &env_kill);
        wait_for_file(&claimed_file);
        let claimed_text = std::fs::read_to_string(&claimed_file).unwrap();
        assert!(claimed_text.starts_with("claimed "));
        killed.kill().unwrap();
        assert!(!killed.wait().unwrap().success());

        let after_kill = Budget::new(library2, 100_000);
        let claims = after_kill.claims().unwrap();
        assert_eq!(claims.len(), 1);
        assert_eq!(claimed_text.trim(), format!("claimed {}", claims[0].token()));
        assert_eq!(after_kill.used().unwrap(), 700);
        assert_eq!(
            after_kill.charged_paths().unwrap(),
            vec![("installed/root".to_string(), 700)]
        );
        let recovery_result = library2.join("recovery.txt");
        let mut recovery = spawn_claim_worker(
            "reverse",
            &[
                ("PLINTH_CLAIM_LIB", library2.display().to_string()),
                ("PLINTH_CLAIM_LIMIT", "100000".into()),
                ("PLINTH_CLAIM_RESULT", recovery_result.display().to_string()),
            ],
        );
        wait_for_file(&recovery_result);
        assert!(recovery.wait().unwrap().success());
        assert_eq!(std::fs::read_to_string(&recovery_result).unwrap(), "ok");
        let recovered = Budget::new(library2, 100_000);
        assert!(recovered.claims().unwrap().is_empty());
        assert_eq!(
            recovered.charged_paths().unwrap(),
            vec![("stage".to_string(), 700)]
        );
        std::fs::remove_file(&stage).unwrap();
        assert_eq!(
            recovered
                .give_back_deleted(
                    &[Deleted { path: stage.clone(), freed: 700 }],
                    "cleanup recovered staging"
                )
                .unwrap()
                .bytes,
            700
        );
        assert_eq!(recovered.used().unwrap(), 0);
        assert!(recovered.claims().unwrap().is_empty());

        // A second interrupted process that published the package is recovered
        // by an explicit commit in a fresh process; deletion refunds once.
        let d3 = lib();
        let library3 = d3.path();
        let budget3 = Budget::new(library3, 100_000);
        let stage3 = library3.join("stage");
        let installed3 = library3.join("installed/root");
        std::fs::write(&stage3, vec![4u8; 300]).unwrap();
        charge_test_path(&budget3, &stage3, 300);
        let claimed3 = library3.join("claimed.txt");
        let env_kill3 = [
            ("PLINTH_CLAIM_LIB", library3.display().to_string()),
            ("PLINTH_CLAIM_LIMIT", "100000".into()),
            ("PLINTH_CLAIM_RESULT", claimed3.display().to_string()),
            ("PLINTH_CLAIM_FROM", stage3.display().to_string()),
            ("PLINTH_CLAIM_TO", installed3.display().to_string()),
            ("PLINTH_CLAIM_BYTES", "300".into()),
        ];
        let mut killed3 = spawn_claim_worker("claim_wait", &env_kill3);
        wait_for_file(&claimed3);
        std::fs::create_dir_all(&installed3).unwrap();
        std::fs::write(installed3.join("user.bin"), vec![5u8; 300]).unwrap();
        killed3.kill().unwrap();
        assert!(!killed3.wait().unwrap().success());
        let recovery_commit = library3.join("commit.txt");
        let mut committer = spawn_claim_worker(
            "commit",
            &[
                ("PLINTH_CLAIM_LIB", library3.display().to_string()),
                ("PLINTH_CLAIM_LIMIT", "100000".into()),
                ("PLINTH_CLAIM_RESULT", recovery_commit.display().to_string()),
            ],
        );
        wait_for_file(&recovery_commit);
        assert!(committer.wait().unwrap().success());
        assert_eq!(std::fs::read_to_string(&recovery_commit).unwrap(), "ok");
        let committed = Budget::new(library3, 100_000);
        assert!(committed.claims().unwrap().is_empty());
        assert_eq!(
            committed.charged_paths().unwrap(),
            vec![("installed/root".to_string(), 300)]
        );
        std::fs::remove_dir_all(&installed3).unwrap();
        assert_eq!(
            committed
                .give_back_deleted(
                    &[Deleted { path: installed3.clone(), freed: 300 }],
                    "cleanup committed install"
                )
                .unwrap()
                .bytes,
            300
        );
        assert_eq!(committed.used().unwrap(), 0);
        assert_eq!(
            committed
                .give_back_deleted(
                    &[Deleted { path: installed3.clone(), freed: 300 }],
                    "repeat cleanup committed"
                )
                .unwrap()
                .bytes,
            0
        );
        assert!(committed.claims().unwrap().is_empty());
    }


    #[test]
    fn claim_invalidated_by_charge_and_refund_mutations() {
        let d = lib();
        let library = d.path();
        let budget = Budget::new(library, 10_000);
        let stage = library.join("stage");
        let dest = library.join("dest");
        charge_test_path(&budget, &stage, 500);
        let claim = budget.claim_charge_transfer(&stage, &dest, 500).unwrap();
        charge_test_path(&budget, &dest, 10);
        assert_eq!(budget.charged_paths().unwrap(), vec![("dest".to_string(), 510)]);
        assert!(budget.claims().unwrap().is_empty());
        let before = std::fs::read(library.join(FILE_NAME)).unwrap();
        assert!(matches!(
            budget.reverse_charge_claim(&claim),
            Err(ChargeClaimError::ClaimLost { .. })
        ));
        assert_eq!(std::fs::read(library.join(FILE_NAME)).unwrap(), before);
        assert_eq!(budget.used().unwrap(), 510);
        assert_eq!(
            budget
                .give_back_deleted(
                    &[Deleted { path: dest.clone(), freed: 510 }],
                    "cleanup charged target"
                )
                .unwrap()
                .bytes,
            510
        );
        assert_eq!(budget.used().unwrap(), 0);

        let d2 = lib();
        let library2 = d2.path();
        let budget2 = Budget::new(library2, 10_000);
        let stage2 = library2.join("stage");
        let dest2 = library2.join("dest");
        charge_test_path(&budget2, &stage2, 400);
        let claim2 = budget2.claim_charge_transfer(&stage2, &dest2, 400).unwrap();
        let partial = budget2
            .give_back_deleted(
                &[Deleted { path: dest2.clone(), freed: 100 }],
                "partial cleanup"
            )
            .unwrap();
        assert_eq!(partial.bytes, 100);
        assert!(budget2.claims().unwrap().is_empty());
        assert!(matches!(
            budget2.reverse_charge_claim(&claim2),
            Err(ChargeClaimError::ClaimLost { .. })
        ));
        assert_eq!(
            budget2.charged_paths().unwrap(),
            vec![("dest".to_string(), 300)]
        );
        let rest = budget2
            .give_back_deleted(
                &[Deleted { path: dest2.clone(), freed: 300 }],
                "finish cleanup"
            )
            .unwrap();
        assert_eq!(rest.bytes, 300);
        assert_eq!(budget2.used().unwrap(), 0);
        assert!(budget2.claims().unwrap().is_empty());
    }



    #[test]
    fn claim_chain_reuse_rejects_stale_reversal_and_preserves_latest_owner() {
        let d = lib();
        let library = d.path();
        let budget = Budget::new(library, 10_000);
        let a = library.join("a");
        let x = library.join("x");
        let b = library.join("b");
        let c = library.join("c");
        charge_test_path(&budget, &a, 500);
        charge_test_path(&budget, &x, 500);
        assert_eq!(budget.used().unwrap(), 1000);

        let first = budget.claim_charge_transfer(&a, &b, 500).unwrap();
        assert_eq!(budget.claims().unwrap(), vec![first.clone()]);
        let second = budget.claim_charge_transfer(&b, &c, 500).unwrap();
        let claims_after_second = budget.claims().unwrap();
        assert!(
            !claims_after_second
                .iter()
                .any(|claim| claim.token() == first.token()),
            "B->C must invalidate the earlier A->B claim: {claims_after_second:?}"
        );
        assert!(claims_after_second
            .iter()
            .any(|claim| claim.token() == second.token()));
        let third = budget.claim_charge_transfer(&x, &b, 500).unwrap();
        assert_eq!(budget.used().unwrap(), 1000);
        assert_eq!(
            budget.charged_paths().unwrap(),
            vec![("b".to_string(), 500), ("c".to_string(), 500)]
        );

        let ledger = library.join(FILE_NAME);
        let before = std::fs::read(&ledger).unwrap();
        let stale_first = budget.reverse_charge_claim(&first).unwrap_err();
        assert!(
            matches!(stale_first, ChargeClaimError::ClaimLost { .. }),
            "stale A->B reversal must fail against X's new B occupancy: {stale_first}"
        );
        assert_eq!(std::fs::read(&ledger).unwrap(), before);
        assert_eq!(
            budget.charged_paths().unwrap(),
            vec![("b".to_string(), 500), ("c".to_string(), 500)],
            "X's new B occupancy must remain untouched"
        );
        let claims = budget.claims().unwrap();
        assert_eq!(claims, vec![third.clone()]);
        assert_eq!(claims[0].from_key(), "x");
        assert_eq!(claims[0].to_key(), "b");
        assert_eq!(claims[0].bytes(), 500);
        let stale_second = budget.reverse_charge_claim(&second).unwrap_err();
        assert!(
            matches!(stale_second, ChargeClaimError::ClaimLost { .. }),
            "stale B->C reversal must fail: {stale_second}"
        );
        assert_eq!(std::fs::read(&ledger).unwrap(), before);

        let reopened = Budget::new(library, 10_000);
        assert_eq!(reopened.claims().unwrap(), vec![third.clone()]);
        assert_eq!(reopened.reverse_charge_claim(&first), Err(ChargeClaimError::ClaimLost {
            token: first.token.clone(),
        }));
        assert_eq!(std::fs::read(&ledger).unwrap(), before);
        assert_eq!(
            reopened.charged_paths().unwrap(),
            vec![("b".to_string(), 500), ("c".to_string(), 500)]
        );
        reopened.reverse_charge_claim(&third).unwrap();
        assert!(reopened.claims().unwrap().is_empty());
        assert_eq!(
            reopened.charged_paths().unwrap(),
            vec![("c".to_string(), 500), ("x".to_string(), 500)]
        );
    }

    #[test]
    fn claim_and_reverse_success_invalidate_touching_claims_but_keep_unrelated() {
        let d = lib();
        let library = d.path();
        let budget = Budget::new(library, 20_000);
        let a = library.join("a");
        let b = library.join("b");
        let c = library.join("c");
        let dpath = library.join("d");
        let e = library.join("e");
        let x = library.join("x");
        charge_test_path(&budget, &a, 500);
        charge_test_path(&budget, &dpath, 500);
        charge_test_path(&budget, &x, 500);
        let unrelated = budget.claim_charge_transfer(&dpath, &e, 500).unwrap();
        let claim_ab = budget.claim_charge_transfer(&a, &b, 500).unwrap();
        let claims = budget.claims().unwrap();
        assert_eq!(claims.len(), 2);
        assert!(claims.iter().any(|claim| claim == &unrelated));
        assert!(claims.iter().any(|claim| claim == &claim_ab));

        let claim_bc = budget.claim_charge_transfer(&b, &c, 500).unwrap();
        let claims = budget.claims().unwrap();
        assert_eq!(claims.len(), 2, "{claims:?}");
        assert!(claims.iter().any(|claim| claim == &unrelated));
        assert!(claims.iter().any(|claim| claim == &claim_bc));
        assert!(!claims.iter().any(|claim| claim == &claim_ab));

        // Inject legacy/overlapping markers touching both ends of claim_bc;
        // a successful reversal must invalidate them in the same locked write,
        // while an unrelated claim stays intact.
        let ledger = library.join(FILE_NAME);
        let mut value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&ledger).unwrap()).unwrap();
        let claims_obj = value["claims"].as_object_mut().unwrap();
        claims_obj.insert(
            "stale-c".into(),
            serde_json::json!({"token":"stale-c","from":"ghost","to":"c","bytes":500}),
        );
        claims_obj.insert(
            "stale-b".into(),
            serde_json::json!({"token":"stale-b","from":"b","to":"ghost2","bytes":500}),
        );
        std::fs::write(&ledger, serde_json::to_vec_pretty(&value).unwrap()).unwrap();
        budget.reverse_charge_claim(&claim_bc).unwrap();
        assert_eq!(budget.claims().unwrap(), vec![unrelated.clone()]);
        assert_eq!(
            budget.charged_paths().unwrap(),
            vec![
                ("b".to_string(), 500),
                ("e".to_string(), 500),
                ("x".to_string(), 500),
            ]
        );

        // Failed claim transfer and failed reversal must not modify any other
        // records/claims (including unrelated and current ownership markers).
        let d2 = lib();
        let library2 = d2.path();
        let budget2 = Budget::new(library2, 20_000);
        let u1 = library2.join("u1");
        let u2 = library2.join("u2");
        let a2 = library2.join("a2");
        let x2 = library2.join("x2");
        let f2 = library2.join("f2");
        let occupied = library2.join("occupied");
        charge_test_path(&budget2, &u1, 500);
        charge_test_path(&budget2, &a2, 500);
        charge_test_path(&budget2, &x2, 500);
        charge_test_path(&budget2, &occupied, 500);
        let unrelated2 = budget2.claim_charge_transfer(&u1, &u2, 500).unwrap();
        let current = budget2.claim_charge_transfer(&x2, &f2, 500).unwrap();
        let ledger2 = library2.join(FILE_NAME);
        let before_failed_claim = std::fs::read(&ledger2).unwrap();
        assert_eq!(
            budget2.claim_charge_transfer(&a2, &occupied, 500),
            Err(ChargeClaimError::TargetOccupied {
                key: "occupied".into(),
                bytes: 500,
            })
        );
        assert_eq!(std::fs::read(&ledger2).unwrap(), before_failed_claim);
        let claims = budget2.claims().unwrap();
        assert_eq!(claims.len(), 2);
        assert!(claims.iter().any(|claim| claim == &unrelated2));
        assert!(claims.iter().any(|claim| claim == &current));

        // Put an unexpected charge back on the claimed source key: reversal
        // fails diagnostically without changing the ledger or other claims.
        let mut value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&ledger2).unwrap()).unwrap();
        value["charged"]["x2"] = serde_json::json!(50);
        std::fs::write(&ledger2, serde_json::to_vec_pretty(&value).unwrap()).unwrap();
        let before_failed_reverse = std::fs::read(&ledger2).unwrap();
        assert_eq!(
            budget2.reverse_charge_claim(&current),
            Err(ChargeClaimError::ReverseTargetOccupied {
                token: current.token.clone(),
                key: "x2".into(),
                bytes: 50,
            })
        );
        assert_eq!(std::fs::read(&ledger2).unwrap(), before_failed_reverse);
        let reopened2 = Budget::new(library2, 20_000);
        let claims = reopened2.claims().unwrap();
        assert_eq!(claims.len(), 2);
        assert!(claims.iter().any(|claim| claim == &unrelated2));
        assert!(claims.iter().any(|claim| claim == &current));
        let charged = reopened2.charged_paths().unwrap();
        assert_eq!(
            charged
                .iter()
                .find(|(key, _)| key == "u2")
                .map(|(_, value)| *value),
            Some(500)
        );
        assert_eq!(
            charged
                .iter()
                .find(|(key, _)| key == "f2")
                .map(|(_, value)| *value),
            Some(500)
        );

        // Reverse, reuse the target with a different source, and reject the
        // earlier marker even after reopening.
        let d3 = lib();
        let library3 = d3.path();
        let budget3 = Budget::new(library3, 20_000);
        let a3 = library3.join("a3");
        let x3 = library3.join("x3");
        let b3 = library3.join("b3");
        charge_test_path(&budget3, &a3, 500);
        charge_test_path(&budget3, &x3, 500);
        let old = budget3.claim_charge_transfer(&a3, &b3, 500).unwrap();
        budget3.reverse_charge_claim(&old).unwrap();
        assert!(budget3.claims().unwrap().is_empty());
        assert_eq!(
            budget3.charged_paths().unwrap(),
            vec![("a3".to_string(), 500), ("x3".to_string(), 500)]
        );
        let fresh = budget3.claim_charge_transfer(&x3, &b3, 500).unwrap();
        assert_eq!(budget3.claims().unwrap(), vec![fresh.clone()]);
        let ledger3 = library3.join(FILE_NAME);
        let before_stale = std::fs::read(&ledger3).unwrap();
        assert_eq!(
            budget3.reverse_charge_claim(&old),
            Err(ChargeClaimError::ClaimLost {
                token: old.token.clone(),
            })
        );
        assert_eq!(std::fs::read(&ledger3).unwrap(), before_stale);
        let reopened3 = Budget::new(library3, 20_000);
        assert_eq!(reopened3.claims().unwrap(), vec![fresh.clone()]);
        let charged3 = reopened3.charged_paths().unwrap();
        assert!(charged3.contains(&("b3".to_string(), 500)));
        assert!(charged3.contains(&("a3".to_string(), 500)));
        reopened3.reverse_charge_claim(&fresh).unwrap();
        assert!(reopened3.claims().unwrap().is_empty());
        let charged3 = reopened3.charged_paths().unwrap();
        assert!(charged3.contains(&("a3".to_string(), 500)));
        assert!(charged3.contains(&("x3".to_string(), 500)));
    }


    #[test]
    fn real_process_chain_reuse_stale_reversal_fails_and_preserves_latest_claim() {
        let d = lib();
        let library = d.path();
        let result = library.join("chain-reuse.txt");
        let mut child = spawn_claim_worker(
            "chain_reuse",
            &[
                ("PLINTH_CLAIM_LIB", library.display().to_string()),
                ("PLINTH_CLAIM_LIMIT", "10000".into()),
                ("PLINTH_CLAIM_RESULT", result.display().to_string()),
            ],
        );
        wait_for_file(&result);
        assert!(child.wait().unwrap().success());
        let outcome = std::fs::read_to_string(&result).unwrap();
        assert!(outcome.contains("stale=Err(ClaimLost"), "{outcome}");
        assert!(outcome.contains("unchanged=true"), "{outcome}");
        assert!(outcome.contains("charged=[(\"b\", 500), (\"c\", 500)]"), "{outcome}");
        let third_token = outcome
            .split("third=")
            .nth(1)
            .and_then(|rest| rest.split(';').next())
            .unwrap()
            .to_string();
        assert!(outcome.contains(&format!("tokens=[\"{third_token}\"]")), "{outcome}");

        let reopened = Budget::new(library, 10_000);
        let claims = reopened.claims().unwrap();
        assert_eq!(claims.len(), 1);
        assert_eq!(claims[0].token(), third_token);
        assert_eq!(claims[0].from_key(), "x");
        assert_eq!(claims[0].to_key(), "b");
        assert_eq!(claims[0].bytes(), 500);
        assert_eq!(
            reopened.charged_paths().unwrap(),
            vec![("b".to_string(), 500), ("c".to_string(), 500)]
        );
        assert!(matches!(
            reopened.reverse_charge_claim(&ChargeClaim {
                token: outcome
                    .split("first=")
                    .nth(1)
                    .and_then(|rest| rest.split(';').next())
                    .unwrap()
                    .to_string(),
                from: "a".into(),
                to: "b".into(),
                bytes: 500,
            }),
            Err(ChargeClaimError::ClaimLost { .. })
        ));
        assert_eq!(reopened.claims().unwrap(), claims);
        opened_after_reopen_check(&reopened, claims[0].clone());
    }

    fn opened_after_reopen_check(budget: &Budget, latest: ChargeClaim) {
        budget.reverse_charge_claim(&latest).unwrap();
        assert!(budget.claims().unwrap().is_empty());
        assert_eq!(
            budget.charged_paths().unwrap(),
            vec![("c".to_string(), 500), ("x".to_string(), 500)]
        );
    }

}
