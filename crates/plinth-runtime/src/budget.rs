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
//!   back only when Plinth deletes them itself: a step that fails calls [`Tally::refund`], and a
//!   cleanup through Plinth (the desktop's cache page) calls [`Budget::give_back`]. A folder the
//!   user deletes in Explorer is not noticed, so every refusal says that deleting `.budget.json`
//!   starts a new budget.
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
//! * Bytes deleted later (they stay counted), and anything written outside the library root
//!   (logs, settings, the data folder).

use std::collections::HashMap;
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

    /// Bytes Plinth deleted from the library: take them out of the total, so a cleanup does not spend the budget for ever.
    /// Returns the new total. Nothing is written when `bytes` is 0. Bytes the user deletes in Explorer are not passed here
    /// (Plinth does not see them); deleting the ledger file starts a new budget and every refusal says so.
    pub fn give_back(&self, bytes: u64, what: &str) -> Result<u64, BudgetError> {
        if bytes == 0 || !self.path.exists() {
            return self.used();
        }
        self.with_ledger(true, |l| {
            let freed = bytes.min(l.used_bytes);
            l.used_bytes -= freed;
            l.log.push(LogEntry { what: what.to_string(), bytes: 0, at_unix: now_unix(), freed });
            (l.used_bytes, freed > 0)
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
            st: Mutex::new(TallyState { written: 0, unflushed: 0, known_used: used, held: planned, closed: false }),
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
        let used = self.budget.with_ledger(add > 0, |l| {
            l.used_bytes = l.used_bytes.saturating_add(add);
            (l.used_bytes, add > 0)
        })?;
        st.unflushed = 0;
        st.known_used = used;
        Ok(used)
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

    /// The step deleted everything it wrote: take those bytes back out of the ledger.
    pub fn refund(&self) {
        let mut st = self.st.lock().unwrap_or_else(|p| p.into_inner());
        let flushed = st.written.saturating_sub(st.unflushed);
        st.written = 0;
        st.unflushed = 0;
        if flushed > 0 {
            if let Ok(used) = self.budget.with_ledger(true, |l| {
                l.used_bytes = l.used_bytes.saturating_sub(flushed);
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
        if st.written == 0 {
            return Ok(());
        }
        let (what, bytes, add) = (self.what.clone(), st.written, st.unflushed);
        let used = self.budget.with_ledger(true, |l| {
            l.used_bytes = l.used_bytes.saturating_add(add);
            l.log.push(LogEntry { what, bytes, at_unix: now_unix(), freed: 0 });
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

    /// A cleanup through Plinth gives the bytes back: deleting what was written must not spend the budget for ever.
    #[test]
    fn bytes_deleted_by_plinth_leave_the_ledger() {
        let d = lib();
        let b = Budget::new(d.path(), 1000);
        {
            let m = b.begin("derived folder", 600).unwrap();
            m.wrote(600).unwrap();
        }
        assert_eq!(b.give_back(600, "the failed conversion's folder was deleted").unwrap(), 0);
        assert_eq!(b.used().unwrap(), 0);
        assert_eq!(b.remaining().unwrap(), 1000);
        // the room is really there again
        b.begin("same work again", 600).unwrap().wrote(600).unwrap();
        assert_eq!(b.used().unwrap(), 600);
        // giving back more than is on the ledger never goes below zero, and zero asks for nothing
        assert_eq!(b.give_back(5000, "cleanup").unwrap(), 0);
        assert_eq!(b.give_back(0, "nothing").unwrap(), 0);
        let text = std::fs::read_to_string(d.path().join(FILE_NAME)).unwrap();
        assert!(text.contains("\"freed\""), "the ledger says what a deletion gave back: {text}");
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
