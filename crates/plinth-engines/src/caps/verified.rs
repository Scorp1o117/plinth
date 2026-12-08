//! Facts Plinth measured, keyed by what was measured: the SHA-256 of the exe, and for a fact about the control also the digest of the
//! control files the self-test imports.
//!
//! This is the answer for an engine that cannot be asked (an older `strata-q4-lite` has no `--info <file> --kv` that answers) and has no
//! control to read. It is a table of measurements, not of versions: an entry holds no version number, so a rebuilt exe, a build put in by
//! hand or a release Plinth has never seen falls through to the probes and then to the capability's unknown policy.
//!
//! Add an entry only for something that was measured, with the proof in the entry: what was run, by whom, and what it showed. A claim
//! nobody measured does not belong here. When the entry is wrong, remove it; the engine's own answer always wins over this table.

use super::{Cap, Evidence, Tri};

/// One measurement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub exe_sha256: String,
    /// For a fact about the control's code: the digest ([`super::record::control_digest`]) of the files the self-test imports. `None` for
    /// a fact about the exe.
    pub control_digest: Option<String>,
    pub cap: Cap,
    pub state: Tri,
    /// Which build, in words, without a version number ("the pinned strata-q4-lite.exe for CUDA 13").
    pub note: String,
    /// How it was measured.
    pub proof: String,
}

impl Entry {
    /// The evidence this entry gives for a build whose exe has `exe_sha256`.
    pub fn evidence(&self, exe_sha256: &str) -> Evidence {
        Evidence::Verified { exe_sha256: exe_sha256.to_string(), note: self.note.clone(), proof: self.proof.clone() }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Table {
    entries: Vec<Entry>,
}

/// SHA-256 of the pinned CUDA 13 `strata-q4-lite.exe` (163,067,904 bytes). It is the digest `engine-component.json` of that package lists
/// for the file, and it was computed from the unpacked file as well.
const STRATA_Q4_LITE_PINNED_CUDA13: &str = "50aa17af940a5825db019c0718a259eeee3c03649ffbf3e780f7177034dea03f";

impl Table {
    pub fn new(entries: Vec<Entry>) -> Self {
        Self { entries }
    }

    /// Plinth's own table.
    pub fn builtin() -> Self {
        Self::new(vec![Entry {
            exe_sha256: STRATA_Q4_LITE_PINNED_CUDA13.into(),
            control_digest: None,
            cap: Cap::NativeVision,
            state: Tri::No,
            note: "the pinned strata-q4-lite.exe for CUDA 13".into(),
            proof: "accepts --vision and reads nothing (PR #12 measurement)".into(),
        }])
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// The measurement for `cap` on this exe (and, for a control fact, this control digest), if there is one.
    pub fn find(&self, cap: Cap, exe_sha256: &str, control_digest: Option<&str>) -> Option<&Entry> {
        if exe_sha256.is_empty() {
            return None;
        }
        self.entries.iter().find(|e| {
            let control_matches = match e.control_digest.as_deref() {
                None => true,
                Some(want) => control_digest.is_some_and(|have| have.eq_ignore_ascii_case(want)),
            };
            e.cap == cap && e.exe_sha256.eq_ignore_ascii_case(exe_sha256) && control_matches
        })
    }
}
