//! Big-action confirmation. Anything that would download more than 1 GB or write more than 5 GB of derived files must be
//! confirmed by the user, with the exact size, the target disk and its free space. Nothing large starts from a guess.
//!
//! `PLINTH_MAX_NEW_BYTES` is a hard ceiling for tests and unattended runs, with **one meaning**: the new bytes one library may
//! gain over all its runs (`plinth_runtime::budget`, which keeps the total in `<library>/.budget.json`). A plan is refused when
//! the library's remaining room cannot hold it, and a run whose bytes would take the library over the limit is cancelled. The
//! runtime applies the same total to each step it runs (downloads, unpacking, conversions, engine updates); nothing reads the
//! variable as "per action on its own" any more. Neither one counts the app's own update download or sees another program that
//! uses the same library at the same time.

use super::errors::{ui, UiErr, CHOOSE_SMALLER_FILE};
use plinth_core::msg::{Code, Coded, HasCode};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// Decimal bytes, as the Hub and the volume list count.
pub const CONFIRM_DOWNLOAD_BYTES: u64 = 1_000_000_000;
pub const CONFIRM_WRITE_BYTES: u64 = 5_000_000_000;

/// The limit in force, read with the runtime's own parser (empty or unset: none). For showing, not for a decision: a value that
/// is not a number is an error there, and [`Big::refused`] turns that into a refusal rather than "no limit".
pub fn max_new_bytes() -> Option<u64> {
    plinth_runtime::budget::limit_from_env().ok().flatten()
}

/// The total this library has already gained, the limit, and where the ledger is. `None` when no limit is set. A value that is
/// not a number is an error, and that error is returned here too: a typo must never mean "no limit".
fn ledger(limit: Result<Option<u64>, plinth_runtime::budget::BudgetError>, target: &Path) -> Result<Option<(u64, u64, String)>, Coded> {
    let limit = match limit {
        Ok(Some(n)) => n,
        Ok(None) => return Ok(None),
        Err(e) => return Err(e.coded()),
    };
    let b = plinth_runtime::budget::Budget::new(target, limit);
    let used = b.used().map_err(|e| e.coded())?;
    Ok(Some((limit, used, b.ledger_path().display().to_string())))
}

/// What the plan asks of the disk, in the shape the confirm dialog shows.
#[derive(Clone)]
pub struct Big {
    pub download_bytes: u64,
    pub write_bytes: u64,
    /// The path the dialog shows: the drive and the folder the bytes go to.
    pub target: PathBuf,
    /// The library root whose ledger `.budget.json` counts these bytes. The runtime charges the library root, so a plan whose target
    /// is a subfolder (the native pack's `official/basalt`) must still be checked against the root's ledger.
    pub ledger_root: PathBuf,
    pub free_bytes: Option<u64>,
}

fn disk_label(p: &Path) -> String {
    p.to_string_lossy().chars().next().map(|c| format!("{}:", c.to_ascii_uppercase())).unwrap_or_default()
}

impl Big {
    pub fn required(&self) -> bool {
        self.download_bytes > CONFIRM_DOWNLOAD_BYTES || self.write_bytes > CONFIRM_WRITE_BYTES
    }

    /// Why a refusal is certain, before anything starts: this plan's bytes do not fit in what the library may still add.
    /// The variable has one meaning (the library's total over all runs), so a plan is measured against the same room a step of
    /// the runtime would be measured against.
    pub fn refused(&self) -> Option<Coded> {
        self.refused_at(plinth_runtime::budget::limit_from_env())
    }

    /// [`refused`](Self::refused) with the limit given, so a test can set one without the process environment.
    fn refused_at(&self, limit: Result<Option<u64>, plinth_runtime::budget::BudgetError>) -> Option<Coded> {
        let (limit, used, ledger) = match ledger(limit, &self.ledger_root) {
            Ok(Some(t)) => t,
            Ok(None) => return None,
            // a value that is not a number stops the plan and says what to write: it must not switch the ceiling off
            Err(c) => return Some(c),
        };
        let need = self.download_bytes.saturating_add(self.write_bytes);
        let remaining = limit.saturating_sub(used);
        (need > remaining).then(|| {
            Coded::new(Code::GuardRefused).with("size", need).with("limit", limit).with("used", used).with("remaining", remaining).with("ledger", ledger)
        })
    }

    pub fn json(&self) -> Value {
        let mut reasons = vec![];
        if self.download_bytes > CONFIRM_DOWNLOAD_BYTES {
            reasons.push(Coded::new(Code::GuardReasonDownload).with("size", self.download_bytes));
        }
        if self.write_bytes > CONFIRM_WRITE_BYTES {
            reasons.push(Coded::new(Code::GuardReasonWrite).with("size", self.write_bytes));
        }
        let (hard_limit, budget_used) = match ledger(plinth_runtime::budget::limit_from_env(), &self.ledger_root) {
            Ok(Some((limit, used, _))) => (json!(limit), json!(used)),
            _ => (Value::Null, Value::Null),
        };
        json!({
            "required": self.required(),
            "download_bytes": self.download_bytes,
            "write_bytes": self.write_bytes,
            "new_bytes": self.download_bytes.saturating_add(self.write_bytes),
            "target_disk": disk_label(&self.target),
            "target_path": self.target.to_string_lossy(),
            "ledger": ledger_label(&self.ledger_root),
            "free_bytes": self.free_bytes,
            "reasons": reasons,
            "hard_limit": hard_limit,
            "budget_used_bytes": budget_used,
            "refused": self.refused(),
        })
    }
}

/// Run-time check: a plan that needs confirmation does not start without it, and a refused plan never starts.
pub fn check_run(plan: &Value, confirmed: bool) -> Result<(), UiErr> {
    let c = &plan["confirm"];
    if let Some(r) = c.get("refused").and_then(|r| serde_json::from_value::<Coded>(r.clone()).ok()) {
        return Err(UiErr::new(r, &[CHOOSE_SMALLER_FILE]));
    }
    if c["required"] == json!(true) && !confirmed {
        let dl = c["download_bytes"].as_u64().unwrap_or(0);
        let wr = c["write_bytes"].as_u64().unwrap_or(0);
        return Err(ui(Code::GuardConfirmNeeded, &[("download", json!(dl)), ("write", json!(wr)), ("path", json!(c["target_path"].as_str().unwrap_or("")))], &[]));
    }
    Ok(())
}

/// Where the library's disk ledger is, for a message that tells the user what to delete. The runtime owns the name.
pub fn ledger_label(root: &Path) -> String {
    root.join(plinth_runtime::budget::FILE_NAME).to_string_lossy().into_owned()
}

/// Bytes under `dir` (files only), for the watchdog. Missing folder: 0.
pub fn dir_bytes(dir: &Path) -> u64 {
    dir_bytes_except(dir, |_| false)
}

pub(super) fn dir_bytes_except(dir: &Path, except: impl Fn(&Path) -> bool) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let path = e.path();
            if except(&path) { continue; }
            // `symlink_metadata` is read, not `metadata`, so a link is never followed. On Windows `is_dir()` is also
            // true for a directory junction (it has the directory attribute), so a reparse point is skipped outright:
            // the budget counts a junction under `downloads/`, `components/` or `derived/` as zero, never once more
            // through the folder it points at. Otherwise the same engine files would be charged twice, and a junction
            // out of the library could pull a whole other volume into the count.
            match std::fs::symlink_metadata(&path) {
                Ok(m) if is_reparse_point(&m) => {}
                // A stage may have been renamed or removed since read_dir saw it.
                Ok(m) if m.is_dir() => stack.push(path),
                Ok(m) => total += m.len(),
                Err(_) => {}
            }
        }
    }
    total
}

/// True for a symlink and for a Windows junction (`FILE_ATTRIBUTE_REPARSE_POINT`), which is what the budget must not walk.
fn is_reparse_point(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT, junctions included
    }
    #[cfg(not(windows))]
    meta.file_type().is_symlink()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn big(dl: u64, wr: u64) -> Big {
        Big { download_bytes: dl, write_bytes: wr, target: PathBuf::from("D:\\Plinth"), ledger_root: PathBuf::from("D:\\Plinth"), free_bytes: Some(1_700_000_000_000) }
    }

    #[test]
    fn thresholds_are_one_and_five_gb() {
        assert!(!big(1_000_000_000, 5_000_000_000).required());
        assert!(big(1_000_000_001, 0).required());
        assert!(big(0, 5_000_000_001).required());
    }

    #[test]
    fn confirm_json_names_size_disk_and_free_space() {
        let j = big(0, 24_900_000_000).json();
        assert_eq!(j["required"], true);
        assert_eq!(j["target_disk"], "D:");
        assert_eq!(j["write_bytes"], 24_900_000_000u64);
        assert_eq!(j["free_bytes"], 1_700_000_000_000u64);
        assert_eq!(j["reasons"][0]["code"], "guard_reason_write");
        assert_eq!(j["reasons"][0]["params"]["size"], 24_900_000_000u64);
    }

    /// A junction is a folder to `is_dir()` but a reparse point to `symlink_metadata`: the budget must count its target
    /// once, through the real folder, and never again through the junction (and never walk out of the library).
    #[cfg(windows)]
    #[test]
    fn a_junction_is_not_followed_or_counted_twice() {
        let t = tempfile::tempdir().unwrap();
        let real = t.path().join("real");
        std::fs::create_dir(&real).unwrap();
        std::fs::write(real.join("a.bin"), vec![0u8; 4096]).unwrap();
        let link = t.path().join("link");
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&real)
            .output()
            .is_ok_and(|o| o.status.success());
        if !made {
            eprintln!("skipped: this machine did not let the test make a junction");
            return;
        }
        assert_eq!(dir_bytes(t.path()), 4096, "the junction must not be walked");
    }

    #[test]
    fn a_big_plan_does_not_run_unconfirmed() {
        let plan = json!({ "confirm": big(2_000_000_000, 0).json() });
        assert!(check_run(&plan, false).is_err());
        assert!(check_run(&plan, true).is_ok());
        let small = json!({ "confirm": big(10, 10).json() });
        assert!(check_run(&small, false).is_ok());
    }

    /// Rows 46 and 47: one meaning for `PLINTH_MAX_NEW_BYTES`, the library's total over all runs. An action is measured
    /// against the room that is left, not against the whole limit, and the refusal names the ledger to delete.
    /// The native pack's confirm shows `official/basalt` as its target, but the runtime charges the library root's ledger. The confirm
    /// must read that root, not a ledger that would sit under the subfolder. This is the P2 of the ninth review.
    #[test]
    fn the_ledger_is_the_librarys_root_even_when_the_target_is_a_subfolder() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        let target = root.join("official").join("basalt");
        std::fs::create_dir_all(&target).unwrap();
        let b = plinth_runtime::budget::Budget::new(&root, 1000);
        let tally = b.begin("an earlier run", 600).unwrap();
        tally.wrote(600).unwrap();
        tally.finish().unwrap();
        // the old bug's ledger, under the display target, says nothing was used; it must not decide anything
        std::fs::write(target.join(plinth_runtime::budget::FILE_NAME), br#"{"version":1,"used_bytes":0,"charged":{},"log":[]}"#).unwrap();
        let plan = Big { download_bytes: 500, write_bytes: 0, target: target.clone(), ledger_root: root.clone(), free_bytes: None };
        let c = plan.refused_at(Ok(Some(1000))).expect("600 of the root's 1000 are used; 500 does not fit");
        assert_eq!(c.code, Code::GuardRefused);
        assert_eq!(c.params["used"], json!(600));
        assert_eq!(c.params["ledger"], json!(root.join(plinth_runtime::budget::FILE_NAME).to_string_lossy()));
        let j = plan.json();
        assert_eq!(j["target_path"], json!(target.to_string_lossy()), "the dialog still shows where the bytes go");
        assert_eq!(j["ledger"], json!(root.join(plinth_runtime::budget::FILE_NAME).to_string_lossy()));
        // 400 left: 300 fits, and exactly 400 fits
        let fits = Big { download_bytes: 300, ..plan.clone() };
        assert!(fits.refused_at(Ok(Some(1000))).is_none());
        let exact = Big { download_bytes: 400, ..plan };
        assert!(exact.refused_at(Ok(Some(1000))).is_none());
    }

    #[test]
    fn the_ceiling_is_the_librarys_total_over_all_runs() {
        let t = tempfile::tempdir().unwrap();
        let b = plinth_runtime::budget::Budget::new(t.path(), 1000);
        b.begin("an earlier run", 600).unwrap().wrote(600).unwrap();
        let mut plan = big(0, 500);
        plan.target = t.path().to_path_buf();
        plan.ledger_root = t.path().to_path_buf();
        let c = plan.refused_at(Ok(Some(1000))).expect("500 does not fit in the 400 left");
        assert_eq!(c.code, Code::GuardRefused);
        assert_eq!(c.params["size"], json!(500));
        assert_eq!(c.params["limit"], json!(1000));
        assert_eq!(c.params["used"], json!(600));
        assert_eq!(c.params["remaining"], json!(400));
        assert_eq!(c.params["ledger"], json!(t.path().join(plinth_runtime::budget::FILE_NAME).to_string_lossy()));
        assert!(c.english().contains("delete that file"), "the refusal says how to start a new budget: {}", c.english());
        // exactly the room is allowed, and a download plus a write are added up
        let mut fits = big(200, 200);
        fits.target = t.path().to_path_buf();
        fits.ledger_root = t.path().to_path_buf();
        assert!(fits.refused_at(Ok(Some(1000))).is_none());
        let mut both = big(300, 200);
        both.target = t.path().to_path_buf();
        both.ledger_root = t.path().to_path_buf();
        assert!(both.refused_at(Ok(Some(1000))).is_some());
        // no limit means no refusal at all
        assert!(plan.refused_at(Ok(None)).is_none());
    }

    #[test]
    fn a_value_that_is_not_a_number_refuses_instead_of_switching_the_ceiling_off() {
        let mut plan = big(10, 0);
        plan.target = tempfile::tempdir().unwrap().path().to_path_buf();
        let err = plinth_runtime::budget::BudgetError::BadValue { value: "5GB".into() };
        let c = plan.refused_at(Err(err)).expect("a typo must stop the plan");
        assert_eq!(c.code, Code::BudgetBadValue);
    }

    #[test]
    fn the_confirm_json_says_the_limit_and_what_is_already_counted() {
        let t = tempfile::tempdir().unwrap();
        let b = plinth_runtime::budget::Budget::new(t.path(), 1000);
        b.begin("earlier", 250).unwrap().wrote(250).unwrap();
        let mut plan = big(0, 10);
        plan.target = t.path().to_path_buf();
        let j = plan.json();
        // json() reads the process environment; with no limit set (the normal case, and this test does not set one) the two
        // figures are null, not zero
        if plinth_runtime::budget::limit_from_env().unwrap().is_none() {
            assert_eq!(j["hard_limit"], Value::Null);
            assert_eq!(j["budget_used_bytes"], Value::Null);
        }
    }

    #[test]
    fn dir_bytes_counts_nested_files() {
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(t.path().join("a/b")).unwrap();
        std::fs::write(t.path().join("a/b/x"), [0u8; 10]).unwrap();
        std::fs::write(t.path().join("y"), [0u8; 5]).unwrap();
        assert_eq!(dir_bytes(t.path()), 15);
        assert_eq!(dir_bytes(&t.path().join("none")), 0);
    }
}
