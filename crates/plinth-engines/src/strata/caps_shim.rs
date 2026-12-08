//! The engine-version facts the Strata adapters ask, **one function per capability**.
//!
//! Why this module exists: what a Strata engine does with `--vision` (and whether a run config's `"vision"` section can end a
//! start) changed between the builds Plinth pins, and the answer lives inside the control server's Python, not behind a flag the
//! engine prints. So each answer is written once, here, against the engine's version, with the evidence that says where it comes
//! from. The adapters (`strata::*`, [`crate::control`], [`crate::vision`]) call these functions and never compare a version
//! themselves; when the engines start answering for themselves (a capability probe such as `strata-q4-lite --features`, which
//! 0.1.77 already has: `features vision=1 mtp=1 loop=1 parallel=1 serve=1 dflash2=1 version=0.1.77`), only the bodies below change.
//!
//! The evidence is the downloaded release v0.2.29 (control 0.1.77, `VERSION` / `COMMIT` c6957016) and the engines of v0.2.28 /
//! v0.2.26. File and line references are the control 0.1.77 bundle's own.

use crate::types::BuildRef;

/// Does the **native pack route** read pictures (`strata-q4-lite --model P --vision <Vision.strata>`)?
///
/// Engine 0.1.75 and newer: `strata_control/qwen4_family.py:273` `ENGINE_FEATURE_MIN["vision"] = "0.1.75"`, read by
/// `qwen4_family.py:465-468` (`strata_vision_ready`) and `qwen4_family.py:798-803` (`vision_ready`: "a .strata tier on the
/// standalone host: only with an engine that has it"); `qwen4_family.py:1533` then writes `[--vision, <path>]`. The engine
/// agrees: 0.1.77's `strata-q4-lite.exe --features` says `vision=1`, and `--vision` takes a file (`usage: strata-q4-lite
/// --vision Vision.strata --encode-image …`). 0.1.74 and older accept `--vision` and ignore it — without a file it only prints
/// "note: --vision (no file) is accepted and ignored (that feature is not built into this engine yet)".
///
/// The card is *not* part of this: the control server has no card rule for it, so an AMD build of 0.1.76 would read pictures if
/// it were asked. Upstream keeps them off on AMD for a measured reason (see the plan's sentence in
/// [`crate::strata::native_vision_decision`]); that is a card question, not a version one.
pub fn native_vision(build: &BuildRef) -> bool {
    at_least(&build.version, "0.1.75")
}

/// Must the **GGUF route** tell the control server the family build name (`model_name`) for it to keep a bare `--vision`?
///
/// Yes for every engine Plinth pins. `serve/qwen4_kind.py:224-227` drops the flag when
/// `(not vision_ready(build_of_model_name(model_name), backend) and not block) or (info is not None and info.get("images") != "1")`
/// — the name decides when there is no usable `"vision"` section, and the engine's own `--info --kv` line must say `images=1` as
/// well. 0.1.74.1 knew only the name (`strata_control/qwen4_family.build_of_model_name`); the name is still what
/// `build_of_model_name` reads, so Plinth writes it and its own alias in `aliases` for both. (0.1.75 and newer also accept a
/// usable section in place of the name, which Plinth writes anyway — both are written, so this stays true.)
pub fn gguf_vision_needs_family_name(_build: &BuildRef) -> bool {
    true
}

/// Is `--vision` a **bare switch that must stay the last argument** on the `strata` program (the GGUF route and the Mac tier)?
///
/// Yes for every engine Plinth pins. `strata.exe --help` in 0.1.77: "`--vision`  `--serve` takes images too (GENI requests;
/// embeddings from strata-vision)". The control server removes it with a walker that eats the following token when it does not
/// start with `--` (`serve/qwen4_kind.py:160-167` `_without`), and since #7905 / v0.2.29 it first normalises it to a bare switch
/// (`serve/qwen4_kind.py:171-181` `bare_vision`: "an older Load wrote `--vision <Vision.strata>`"), so a value written by anyone
/// is dropped, never kept.
pub fn bare_vision_last(_build: &BuildRef) -> bool {
    true
}

/// Does a run config `"vision"` section that names a file the control server cannot open **end the whole start** (so Plinth must
/// refuse at the prepare instead of starting text-only)?
///
/// Yes for every engine Plinth pins, and it is the honest answer independent of the server: the person approved a start with
/// pictures, so a projector or reader that was there at the plan and is gone now is a refusal, not a silent text-only run.
/// Control 0.1.74.1 ends the start. Control 0.1.77 tolerates a *Qwen4* projector that is gone (`serve/qwen4_kind.py:219-223`
/// drops the section and the flags with a note) but not the other families' readers, so this stays true for all of them.
pub fn vision_section_fatal(_build: &BuildRef) -> bool {
    true
}

/// `have >= want`, part by part, with a missing part counting as 0 (`0.1.74.1` is newer than `0.1.74` and older than `0.1.75`).
/// A part that is not a number counts as 0 (no pinned engine has one).
fn at_least(have: &str, want: &str) -> bool {
    let parse = |text: &str| -> Vec<u64> {
        text.trim()
            .split('.')
            .map(|p| p.chars().take_while(char::is_ascii_digit).collect::<String>().parse().unwrap_or(0))
            .collect()
    };
    let (a, b) = (parse(have), parse(want));
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (a.get(i).copied().unwrap_or(0), b.get(i).copied().unwrap_or(0));
        if x != y {
            return x > y;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Backend, EngineId};

    fn build(version: &str) -> BuildRef {
        BuildRef { engine: EngineId::Strata, version: version.into(), backend: Backend::Cuda13 }
    }

    #[test]
    fn the_version_compare_reads_the_parts_and_pads_them() {
        assert!(at_least("0.1.77", "0.1.75"));
        assert!(at_least("0.1.75", "0.1.75"));
        assert!(at_least("0.1.75.1", "0.1.75"), "a fourth part counts: 0.1.75.1 is newer than 0.1.75");
        assert!(!at_least("0.1.74", "0.1.75"));
        assert!(at_least("0.1.74.1", "0.1.74"), "0.1.74.1 is one fix on top of 0.1.74");
        assert!(!at_least("0.1.74.1", "0.1.75"), "and still older than 0.1.75");
        assert!(!at_least("0.2.0", "0.10.0"), "parts are numbers, not text: 2 is smaller than 10");
        assert!(!at_least("", "0.1.75"), "an unknown version is the old engine, the safe answer");
    }

    #[test]
    fn the_native_picture_reader_arrives_with_engine_0_1_75() {
        // the two build records the plans are made with
        assert!(!native_vision(&build("0.1.74")), "0.1.74: --vision is accepted and ignored");
        assert!(native_vision(&build("0.1.75")), "0.1.75: the first engine that reads them");
        assert!(native_vision(&build("0.1.77")), "0.1.77: the engine this issue pins");
        // the card is not part of this answer: a HIP 0.1.76 build reads pictures too, which is why the plan keeps them off on an
        // AMD card itself (see `crate::strata::native_vision_decision`)
        assert!(native_vision(&build("0.1.76")));
    }

    #[test]
    fn the_python_side_facts_hold_for_every_build_plinth_pins() {
        for version in ["0.1.74", "0.1.74.1", "0.1.75.1", "0.1.76", "0.1.77"] {
            assert!(gguf_vision_needs_family_name(&build(version)), "{version}");
            assert!(bare_vision_last(&build(version)), "{version}");
            assert!(vision_section_fatal(&build(version)), "{version}");
        }
    }
}
