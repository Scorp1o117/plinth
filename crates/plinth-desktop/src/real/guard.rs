//! Big-action confirmation. Anything that would download more than 1 GB or write more than 5 GB of derived files must be
//! confirmed by the user, with the exact size, the target disk and its free space. Nothing large starts from a guess.
//!
//! `PLINTH_MAX_NEW_BYTES` is a hard ceiling for tests and unattended runs: a download plan above it is refused, and a
//! running download or conversion that has put more than that many new bytes on disk is cancelled. This check is per
//! action. The runtime reads the same variable as a cumulative budget per library (`plinth_runtime::budget`: downloads,
//! unpacking, conversion and engine updates, summed over runs). Neither one counts the app's own update download or sees
//! another program that uses the same library at the same time.

use super::errors::{ui, UiErr, CHOOSE_SMALLER_FILE};
use plinth_core::msg::{Code, Coded};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// Decimal bytes, as the Hub and the volume list count.
pub const CONFIRM_DOWNLOAD_BYTES: u64 = 1_000_000_000;
pub const CONFIRM_WRITE_BYTES: u64 = 5_000_000_000;

pub fn max_new_bytes() -> Option<u64> {
    std::env::var("PLINTH_MAX_NEW_BYTES").ok().and_then(|v| v.trim().parse().ok()).filter(|n: &u64| *n > 0)
}

/// What the plan asks of the disk, in the shape the confirm dialog shows.
pub struct Big {
    pub download_bytes: u64,
    pub write_bytes: u64,
    pub target: PathBuf,
    pub free_bytes: Option<u64>,
}

fn disk_label(p: &Path) -> String {
    p.to_string_lossy().chars().next().map(|c| format!("{}:", c.to_ascii_uppercase())).unwrap_or_default()
}

impl Big {
    pub fn required(&self) -> bool {
        self.download_bytes > CONFIRM_DOWNLOAD_BYTES || self.write_bytes > CONFIRM_WRITE_BYTES
    }

    /// Why a refusal is certain, before anything starts (a download above the hard ceiling).
    pub fn refused(&self) -> Option<Coded> {
        let max = max_new_bytes()?;
        (self.download_bytes > max).then(|| Coded::new(Code::GuardRefused).with("size", self.download_bytes).with("limit", max))
    }

    pub fn json(&self) -> Value {
        let mut reasons = vec![];
        if self.download_bytes > CONFIRM_DOWNLOAD_BYTES {
            reasons.push(Coded::new(Code::GuardReasonDownload).with("size", self.download_bytes));
        }
        if self.write_bytes > CONFIRM_WRITE_BYTES {
            reasons.push(Coded::new(Code::GuardReasonWrite).with("size", self.write_bytes));
        }
        json!({
            "required": self.required(),
            "download_bytes": self.download_bytes,
            "write_bytes": self.write_bytes,
            "new_bytes": self.download_bytes + self.write_bytes,
            "target_disk": disk_label(&self.target),
            "target_path": self.target.to_string_lossy(),
            "free_bytes": self.free_bytes,
            "reasons": reasons,
            "hard_limit": max_new_bytes(),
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

/// Bytes under `dir` (files only), for the watchdog. Missing folder: 0.
pub fn dir_bytes(dir: &Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            match e.metadata() {
                Ok(m) if m.is_dir() => stack.push(e.path()),
                Ok(m) => total += m.len(),
                Err(_) => {}
            }
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    fn big(dl: u64, wr: u64) -> Big {
        Big { download_bytes: dl, write_bytes: wr, target: PathBuf::from("D:\\Plinth"), free_bytes: Some(1_700_000_000_000) }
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

    #[test]
    fn a_big_plan_does_not_run_unconfirmed() {
        let plan = json!({ "confirm": big(2_000_000_000, 0).json() });
        assert!(check_run(&plan, false).is_err());
        assert!(check_run(&plan, true).is_ok());
        let small = json!({ "confirm": big(10, 10).json() });
        assert!(check_run(&small, false).is_ok());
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
