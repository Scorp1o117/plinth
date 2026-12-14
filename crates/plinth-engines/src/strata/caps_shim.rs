//! The facts the Strata adapters ask about an engine build, **one function per capability**.
//!
//! No function here compares a version. What a build can do comes from the build ([`crate::caps`]): what the engine says
//! (`strata-q4-lite --features`: `features vision=1 mtp=1 loop=1 parallel=1 serve=1 dflash2=1 version=0.1.77`), what the control's own
//! code says (the control self-test), or a measurement of that exact exe (Plinth's table, keyed by the exe's SHA-256), recorded once per
//! build in `plinth-caps.json`. The version may appear in a sentence as part of the engine's own words, never as the reason.
//!
//! The adapters (`strata::*`, [`crate::control`], [`crate::vision`]) call these functions and never compare a version themselves. The
//! three functions that return `true` for every build say why that is safe; they are not version checks waiting to be written again.
//!
//! The evidence is the downloaded release v0.2.29 (control 0.1.77, `VERSION` / `COMMIT` c6957016) and the engines of v0.2.28 /
//! v0.2.26. File and line references are the control 0.1.77 bundle's own.

use crate::caps::{self, Cap, Fact, Mode};
use crate::library::Library;
use crate::types::{BuildRef, InstalledBuild};

/// Does the **native pack route** read pictures (`strata-q4-lite --model P --vision <Vision.strata>`)? The answer is the build's own fact
/// ([`Cap::NativeVision`]), with the evidence that decided it, so the plan can say why:
///
/// * `Yes`: the engine said so (`--features`: `vision=1`, or a start-up line with `images=1`). Pictures are on, and the card rules of
///   [`crate::strata::native_vision_decision`] still apply.
/// * `No`: the engine said `vision=0`, or Plinth measured that exact exe (the pinned 0.1.74 `strata-q4-lite.exe` accepts `--vision`
///   and reads nothing: PR #12). Pictures are off.
/// * `Unknown`: nobody knows (an engine that does not answer `--features` and is not in the table). Pictures are off, and the sentence
///   says it is not known. Unknown never refuses a start.
///
/// Read in [`Mode::Preview`]: a plan writes nothing. The record is written by a real start ([`caps::ensure_recorded`]). With no record
/// only `--features` is asked, once per process and exe ([`caps::fact_of`]).
///
/// The card is *not* part of this: the control server has no card rule for it, so an AMD build of 0.1.76 would read pictures if it were
/// asked. Upstream keeps them off on AMD for a measured reason (see the plan's sentence in [`crate::strata::native_vision_decision`]);
/// that is a card question, not an engine one.
pub fn native_vision(lib: &Library, build: &InstalledBuild) -> Fact {
    caps::fact_of(lib, build, Cap::NativeVision, Mode::Preview)
}

/// Does this build's **control server** keep `--vision <file>` for this pack, and which model name makes it so? The engine reading
/// pictures ([`native_vision`]) is only half of it: control 0.1.77 (`serve/qwen4_kind.py::extra_args`) removes `--vision` from a `.strata`
/// start unless the run config's `model_name` is one of its builds (`qwen4-35b-a3b-compact`) and the control sees an engine that reads
/// pictures in its own component folder ([`crate::strata::components`]). Plinth asks the control's own code, on the run config and
/// arguments it will write, and keeps the answer per pack in the record ([`Cap::NativeVisionKeptByControl`]).
///
/// The model name comes from the control (`build_of_file` of the pack), else from Plinth's own knowledge of the one pack it has pinned
/// ([`crate::qwen4::native_family_model_name`]) once the control has read it as one of its builds. A pack the control does not know and
/// Plinth has no name for keeps the alias as `model_name`, the control drops `--vision`, and the answer is No.
///
/// Read in [`Mode::Preview`]: a plan writes nothing; the record is written by the start ([`caps::ensure_recorded`]).
pub fn native_pack(lib: &Library, build: &InstalledBuild, pack: &std::path::Path) -> caps::PackCaps {
    caps::pack_caps(lib, build, pack, Mode::Preview)
}

/// Must the **GGUF route** tell the control server the family build name (`model_name`) for it to keep a bare `--vision`?
///
/// The build's own answer ([`Cap::GgufVisionNeedsFamilyName`]): `serve/qwen4_kind.py` drops the flag when
/// `(not vision_ready(build_of_model_name(model_name), backend) and not block) or (info is not None and info.get("images") != "1")`.
/// 0.1.74.1 knew only the name, so it keeps `--vision` for the family key and drops it for an alias (Yes: the name is needed).
/// 0.1.75.2 and 0.1.77 keep it for the alias too, and for a usable `"vision"` section, which Plinth writes on every start that
/// has pictures (No: a file whose name names no known build can still read them). The self-test asks exactly that, with a vision
/// section in the arguments ([`caps::probe::CONTROL_SELFTEST_PY`]).
///
/// Why the answer matters and a constant was wrong: the name is Plinth's to write only when it knows the build. For a file outside
/// the three names it knows ([`crate::qwen4::gguf_family_model_name`]), a constant Yes turned pictures off even on a control whose own
/// code keeps them from the section (the model-name gate issue #383). A control that was not read, said nothing, or says the name
/// decides keeps the name requirement: Plinth does not claim pictures a control may drop.
///
/// Read in [`Mode::Preview`]: a plan writes nothing (see [`crate::caps::fact_of`]).
pub fn gguf_vision_needs_family_name(lib: &Library, build: &InstalledBuild) -> bool {
    needs_family_name_of(&caps::fact_of(lib, build, Cap::GgufVisionNeedsFamilyName, Mode::Preview))
}

/// [`gguf_vision_needs_family_name`] for a fact already read: only a control that answered **no** keeps `--vision` without the
/// family name (it keeps it for the alias, and for the usable `"vision"` section Plinth writes). Not known and yes keep the name
/// requirement, which is the stricter answer and the one a named model gets anyway.
pub fn needs_family_name_of(fact: &Fact) -> bool {
    fact.state != caps::Tri::No
}

/// Is `--vision` a **bare switch that must stay the last argument** on the `strata` program (the GGUF route and the Mac tier)?
///
/// Yes for every engine Plinth pins. `strata.exe --help` in 0.1.77: "`--vision`  `--serve` takes images too (GENI requests;
/// embeddings from strata-vision)". The control server removes it with a walker that eats the following token when it does not
/// start with `--` (`serve/qwen4_kind.py:160-167` `_without`), and since #7905 / v0.2.29 it first normalises it to a bare switch
/// (`serve/qwen4_kind.py:171-181` `bare_vision`: "an older Load wrote `--vision <Vision.strata>`"), so a value written by anyone
/// is dropped, never kept.
///
/// Why this is `true` and not asked: a bare `--vision` as the last argument is what every control the self-test has seen handles
/// ([`Cap::BareVisionLast`]: Yes on controls 0.1.74.1, 0.1.75.2 and 0.1.77, whose `_without` eats the token after `--vision`), and it is
/// the form that stays safe where that were not so.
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
///
/// Why this is `true` and not asked: it is the owner's rule for the GGUF route, whatever the control would do. The control self-test
/// ([`Cap::VisionSectionFatal`]) found controls 0.1.75.2 and 0.1.77 go on text-only (No) and could not ask 0.1.74.1 (Unknown; its own
/// code ends the start). The **native route is different**: `strata-q4-lite --vision <file>` with a missing file prints one line
/// (`[vision] pictures are off: Failed to open .strata file: ...`) and the model starts text-only
/// ([`Cap::NativeVisionMissingFileDegrades`], known from that start-up line). The native plan still names the file and leaves pictures
/// off when it is not beside the pack.
pub fn vision_section_fatal(_build: &BuildRef) -> bool {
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
    fn the_python_side_facts_hold_for_every_build_plinth_pins() {
        for version in ["0.1.74", "0.1.74.1", "0.1.75.1", "0.1.76", "0.1.77"] {
            assert!(bare_vision_last(&build(version)), "{version}");
            assert!(vision_section_fatal(&build(version)), "{version}");
        }
    }

    #[test]
    fn the_family_name_is_required_only_where_the_control_was_read_and_said_so() {
        let at = "2026-01-01T00:00:00.000Z";
        let said = |state| Fact {
            state,
            evidence: caps::Evidence::ControlSaid { function: "serve.qwen4_kind.extra_args".into(), input: "a vision section".into(), output: String::new() },
            at: Some(at.to_string()),
            declared: Vec::new(),
        };
        // a control that keeps --vision for an alias and for the section: a file whose name names no build can still read pictures
        assert!(!needs_family_name_of(&said(caps::Tri::No)));
        // the older control that keeps it for the family key only, and a control nobody read: the name is written, or pictures stay off
        assert!(needs_family_name_of(&said(caps::Tri::Yes)));
        assert!(needs_family_name_of(&said(caps::Tri::Unknown)));

        // and the shim reads the build's own record, never a version: a build nobody asked is not claimed to keep pictures
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let build = crate::qwen4_tests::strata_build(&lib, t.path());
        assert!(gguf_vision_needs_family_name(&lib, &build), "no record and no control to ask: the name stays required");
    }
}
