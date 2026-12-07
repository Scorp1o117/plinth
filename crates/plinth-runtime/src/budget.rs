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
//!   record of every path it charged (a blob a download put in the store, the folder a conversion
//!   wrote), and a cleanup gives back only the charged bytes of paths it really deleted. Files that
//!   were in the library before the ledger existed, or that something else put there, are never
//!   given back. A step that fails calls [`Tally::refund`], which also drops what that step charged;
//!   a cleanup through Plinth (the desktop's cache page) calls [`Budget::give_back_deleted`]. When
//!   Plinth renames a charged folder (a finished conversion's `….partial` folder becomes its
//!   final folder) the record follows it in one ledger write ([`Budget::rename_charged`]). A path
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
//!   archives, output of conversions, and engine updates (download and unpack).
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
use std::sync::{Mutex, OnceLock};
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
            l.charged.remove(&to_key);
            l.charged.insert(to_key.clone(), bytes);
            (bytes, true)
        })
    }

    /// Records that `bytes` a finished step already added to the total belong to `path` (the native pack's download: the
    /// blocking downloader adds the bytes through its own meter, which is gone by the time the caller learns where the file
    /// landed, so there is no meter left to call [`Tally::charge_path`] on). The record never exceeds what the ledger counts
    /// for that path (the same clamp as a meter's charges), so a later refund cannot give back more than was charged, and
    /// nothing is recorded for a path whose bytes the ledger does not hold. Returns the bytes recorded (0 when none).
    pub fn record_charged(&self, path: &Path, bytes: u64) -> Result<u64, BudgetError> {
        if bytes == 0 || !self.path.exists() {
            return Ok(0);
        }
        let Some(key) = self.key_of(path) else { return Ok(0) };
        let mut charges = BTreeMap::new();
        charges.insert(key.clone(), bytes);
        self.with_ledger(true, |l| {
            let before = l.charged.get(&key).copied().unwrap_or(0);
            add_charges(l, &charges);
            let after = l.charged.get(&key).copied().unwrap_or(0);
            (after.saturating_sub(before), true)
        })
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
                    if after == 0 {
                        l.charged.remove(&path);
                        refund.paths.push(path);
                    } else {
                        l.charged.insert(path, after);
                    }
                }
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

    /// A step whose bytes another component added (the native pack's download, behind the blocking downloader whose meter is gone
    /// by the time the caller knows where the file landed) records where they went afterwards: the record never exceeds what the
    /// ledger counts, a cleanup gives it back once, and nothing is invented for bytes the ledger does not hold.
    #[test]
    fn a_record_made_after_the_step_attributes_bytes_the_ledger_already_counts() {
        let d = lib();
        let b = Budget::new(d.path(), 10_000);
        let pack = d.path().join("official/basalt/native.basalt");
        std::fs::create_dir_all(pack.parent().unwrap()).unwrap();
        std::fs::write(&pack, b"ab").unwrap();
        {
            // the downloader's meter: the bytes go into the total and no path is recorded with them
            let m = b.begin("download native.basalt", 800).unwrap();
            m.wrote(800).unwrap();
        }
        assert_eq!(b.used().unwrap(), 800);
        assert!(b.charged_paths().unwrap().is_empty(), "the downloader's meter records no path");
        assert_eq!(b.record_charged(&pack, 800).unwrap(), 800);
        assert_eq!(b.charged_paths().unwrap(), vec![("official/basalt/native.basalt".to_string(), 800)]);
        assert_eq!(b.used().unwrap(), 800, "recording where bytes went adds none");
        assert_eq!(b.record_charged(&pack, 800).unwrap(), 0, "a record never exceeds what is counted");
        assert_eq!(b.charged_paths().unwrap().len(), 1, "and it does not grow the record either");
        let r = b.give_back_deleted(&[Deleted { path: pack.clone(), freed: 800 }], "cache cleanup").unwrap();
        assert_eq!((r.bytes, b.used().unwrap()), (800, 0));
        assert_eq!(b.give_back_deleted(&[Deleted { path: pack, freed: 800 }], "cache cleanup").unwrap().bytes, 0, "nothing twice");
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
}
