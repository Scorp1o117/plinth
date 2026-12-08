//! What an engine build can do, found out from the build and not from its version number.
//!
//! A version string says which release a build is, and Plinth still uses it for that (which package to download, whether an update is
//! newer, what a derived file was made for). It never says what the build can do: a build put in by hand, a rebuilt exe or a control tree
//! of another release break every "version >= x" rule. A capability is instead found in one of three ways, and written down once per
//! build in `plinth-caps.json` (see [`record`]):
//!
//! 1. **The engine said it** ([`Evidence::EngineSaid`]): `exe --info <model file> --kv` (reads the header, loads nothing), or a facts
//!    line the engine printed when it started ([`probe::parse_startup`]).
//! 2. **The control said it** ([`Evidence::ControlSaid`]): the build's own control code, called on fixed inputs by an embedded Python
//!    script ([`probe::control_selftest`]). It answers what the code does, whatever release it is.
//! 3. **Plinth measured it** ([`Evidence::Verified`]): [`verified::Table`], keyed by the SHA-256 of the exe (and of the control's own files
//!    for a control fact), each entry with the proof it came from. No version strings.
//!
//! What a build's own files *declare* (`BUILD.json`, `engine-component.json`) is shown next to the fact ([`Fact::declared`]) and never
//! decides it: `BUILD.json` of the pinned 0.1.74 build says `"vision": "gpu-cuda13"`, and that describes the GGUF route's picture reader,
//! not the native engine.
//!
//! **Precedence** for one fact: engine said > control said > verified > unknown. **Unknown never refuses a start.** Every [`Cap`] says in
//! one place what Plinth does while it does not know (`Cap::unknown_policy`): the owner's rule is that Plinth may warn and the engine
//! decides whether a model runs.
//!
//! **Writing.** [`Mode::Record`] writes the record (a trusted install, an import, an update's staged build, the first start that finds no
//! valid one). [`Mode::Preview`] runs the same probes in memory and writes nothing anywhere: a preview, a `--dry-run`, a listing and every
//! other read-only path use it.
//!
//! Phase 1 (this module): the core and the records. No adapter asks it yet; they still use their version checks until phase 2.

pub mod probe;
pub mod record;
pub mod verified;

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::library::Library;
use crate::types::{EngineId, InstalledBuild};

use record::{Observation, Record};

/// One thing a build may or may not be able to do (or, for the control quirks, may or may not do to Plinth's arguments).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cap {
    /// `strata-q4-lite --vision <Vision.strata>` reads pictures (the native route). Unknown => off.
    NativeVision,
    /// The native route's control keeps `--vision <file>` for this pack: it names the pack as one of its `.strata` builds (the run config's
    /// `model_name`) and sees an engine that reads pictures in the component folder Plinth gives it (`strata::components`). Asked per pack, from
    /// the control's own code (`serve.qwen4_kind.extra_args`). Unknown => off: Plinth does not claim pictures a control may drop.
    NativeVisionKeptByControl,
    /// The control drops `--vision` unless the run config's `model_name` is the family key of the build (the GGUF route). Unknown => write
    /// the family key (and the alias in `aliases`), which is harmless where it does not matter.
    GgufVisionNeedsFamilyName,
    /// The control's argument filter eats the token after `--vision` when it does not start with `--`. Unknown => put `--vision` bare and
    /// last, which is harmless where it does not matter.
    BareVisionLast,
    /// The GGUF route's control: a run config's `vision` section whose files are missing ends the whole start (no text-only fallback).
    /// This is about that control's run config only; the native route is [`Cap::NativeVisionMissingFileDegrades`]. Unknown => check the
    /// files before the start and say so, which is the stricter choice.
    VisionSectionFatal,
    /// The native route: `--vision <file>` naming a file that is missing or unreadable is one line (`[vision] pictures are off: Failed to
    /// open .strata file: ...`) and the model starts text-only. Known only from that start-up line. Unknown => check the file before the
    /// start and say so.
    NativeVisionMissingFileDegrades,
    /// The engine takes the MTP draft layer (Strata `mtp=1`; for Basalt the drafter step, in a later phase). Unknown => off.
    Mtp,
    /// The engine serves several requests at once (`parallel`). Unknown => off.
    Parallel,
    /// The engine has its own `--serve` mode (`serve=1`). Unknown => off.
    Serve,
}

/// What Plinth does while a [`Cap`] is [`Tri::Unknown`], and the sentence that says why. Unknown never means "refuse the start".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnknownPolicy {
    /// `true`: behave as if the build can (or does); `false`: behave as if it cannot.
    pub assume: bool,
    /// The sentence a person reads next to the answer, complete on its own.
    pub reason: &'static str,
}

impl Cap {
    pub const ALL: [Cap; 9] = [
        Cap::NativeVision,
        Cap::NativeVisionKeptByControl,
        Cap::GgufVisionNeedsFamilyName,
        Cap::BareVisionLast,
        Cap::VisionSectionFatal,
        Cap::NativeVisionMissingFileDegrades,
        Cap::Mtp,
        Cap::Parallel,
        Cap::Serve,
    ];

    /// The word the record and `--json` use.
    pub fn key(self) -> &'static str {
        match self {
            Cap::NativeVision => "native_vision",
            Cap::NativeVisionKeptByControl => "native_vision_kept_by_control",
            Cap::GgufVisionNeedsFamilyName => "gguf_vision_needs_family_name",
            Cap::BareVisionLast => "bare_vision_last",
            Cap::VisionSectionFatal => "vision_section_fatal",
            Cap::NativeVisionMissingFileDegrades => "native_vision_missing_file_degrades",
            Cap::Mtp => "mtp",
            Cap::Parallel => "parallel",
            Cap::Serve => "serve",
        }
    }

    /// What the capability is, for a person.
    pub fn label(self) -> &'static str {
        match self {
            Cap::NativeVision => "reads pictures on the native route",
            Cap::NativeVisionKeptByControl => "native route: the control keeps --vision for this pack",
            Cap::GgufVisionNeedsFamilyName => "keeps --vision only for the family model name (GGUF route)",
            Cap::BareVisionLast => "drops the word after --vision (GGUF route)",
            Cap::VisionSectionFatal => "GGUF route: ends the start when the picture reader's files are missing",
            Cap::NativeVisionMissingFileDegrades => "native route: starts text-only when the --vision file is missing",
            Cap::Mtp => "takes the MTP draft layer",
            Cap::Parallel => "serves requests in parallel",
            Cap::Serve => "has its own serve mode",
        }
    }

    /// What Plinth does while the answer is unknown, and why. This is the one place that says it for each capability.
    pub const fn unknown_policy(self) -> UnknownPolicy {
        match self {
            Cap::NativeVision => UnknownPolicy {
                assume: false,
                reason: "Plinth cannot tell whether this engine reads pictures (it does not answer the question and no measurement of this exact build is known), \
                         so pictures stay off.",
            },
            Cap::NativeVisionKeptByControl => UnknownPolicy {
                assume: false,
                reason: "Plinth could not ask this build's control whether it keeps --vision for this pack (it has no Python and control folder to ask, or the question did not run), \
                         so pictures stay off instead of a start that quietly drops them.",
            },
            Cap::GgufVisionNeedsFamilyName => UnknownPolicy {
                assume: true,
                reason: "Plinth could not read this control's code, so it writes the family model name (with your name as an alias), which works either way.",
            },
            Cap::BareVisionLast => UnknownPolicy {
                assume: true,
                reason: "Plinth could not read this control's code, so it puts --vision bare and last on the command line, which works either way.",
            },
            Cap::VisionSectionFatal => UnknownPolicy {
                assume: true,
                reason: "Plinth could not tell whether the GGUF route's control carries on without a missing picture file, so it checks the files before the start \
                         and says so, instead of letting the start fail.",
            },
            Cap::NativeVisionMissingFileDegrades => UnknownPolicy {
                assume: false,
                reason: "Plinth has not seen this native engine start with a missing --vision file, so it checks that the file is there before the start and says so, \
                         instead of relying on a text-only start.",
            },
            Cap::Mtp => UnknownPolicy { assume: false, reason: "Plinth does not know whether this engine takes the MTP draft layer, so it does not ask for it." },
            Cap::Parallel => UnknownPolicy { assume: false, reason: "Plinth does not know whether this engine serves requests in parallel, so it runs one at a time." },
            Cap::Serve => UnknownPolicy { assume: false, reason: "Plinth does not know whether this engine has its own serve mode, so it does not use it." },
        }
    }
}

/// Yes, no, or not known.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tri {
    Yes,
    No,
    Unknown,
}

impl Tri {
    pub fn word(self) -> &'static str {
        match self {
            Tri::Yes => "yes",
            Tri::No => "no",
            Tri::Unknown => "unknown",
        }
    }
}

/// Where an answer came from. The first three decide; [`Evidence::Declared`] is shown and never decides.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Evidence {
    /// The engine itself: `probe` is what was run or read (`strata-q4-lite --info <file> --kv`, `start-up line`), `line` what it printed.
    EngineSaid { probe: String, line: String },
    /// The control's own code, run on a fixed input.
    ControlSaid { function: String, input: String, output: String },
    /// Plinth's table of measurements, keyed by the SHA-256 of the exe. `note` says which build; `proof` says how it was measured.
    Verified { exe_sha256: String, note: String, proof: String },
    /// A file of the build says so (`BUILD.json`, `engine-component.json`): shown, never decisive.
    Declared { file: String, key: String, value: String },
    /// Nothing is known.
    None,
}

impl Evidence {
    /// The order of precedence: engine said > control said > verified. A declaration and `None` do not decide.
    fn rank(&self) -> u8 {
        match self {
            Evidence::EngineSaid { .. } => 3,
            Evidence::ControlSaid { .. } => 2,
            Evidence::Verified { .. } => 1,
            Evidence::Declared { .. } | Evidence::None => 0,
        }
    }

    /// One sentence for a person.
    pub fn sentence(&self) -> String {
        match self {
            Evidence::EngineSaid { probe, line } => format!("the engine said it ({probe}: {line})"),
            Evidence::ControlSaid { function, input, output } => format!("the control's own code said it ({function} on {input}: {output})"),
            Evidence::Verified { exe_sha256, note, proof } => {
                let short: String = exe_sha256.chars().take(12).collect();
                format!("verified on this exact build ({note}, SHA-256 {short}...): {proof}")
            }
            Evidence::Declared { file, key, value } => format!("{file} says {key}: {value} (shown, not used to decide)"),
            Evidence::None => "nothing says".to_string(),
        }
    }
}

/// One answer with where it came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fact {
    pub state: Tri,
    /// What decided it ([`Evidence::None`] for an unknown nobody has said anything about; for an unknown the control or the engine could not
    /// answer, the evidence that says what was tried).
    pub evidence: Evidence,
    /// When the deciding evidence was found (`utc_iso`), if it is a measurement made on this PC.
    pub at: Option<String>,
    /// What the build's own files declare about it, for display only.
    pub declared: Vec<Evidence>,
}

impl Fact {
    fn unknown() -> Fact {
        Fact { state: Tri::Unknown, evidence: Evidence::None, at: None, declared: Vec::new() }
    }
}

/// How Plinth runs the probes of a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Probe when the record is missing or stale and write the record (atomically, into the build's own folder).
    Record,
    /// Probe in memory and write nothing anywhere. Every read-only path uses this.
    Preview,
}

/// The facts of one level: the build, or one model the build was asked about.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Level {
    pub facts: BTreeMap<Cap, Fact>,
    /// The `key=value` words the engine itself said, kept as they were (`mtp`, `serve`, `batch_slots`, ...).
    pub raw: BTreeMap<String, String>,
}

/// The facts about a model, as the engine answered `--info <that file> --kv`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelCaps {
    /// The file's name, for a person.
    pub file: String,
    /// `true` when the engine answered; `false` when it could not be asked (an older engine, a file it does not read, a failure).
    pub asked: bool,
    /// Why it could not be asked, when `asked` is false.
    pub why: Option<String>,
    pub level: Level,
}

/// Everything known about one build.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Caps {
    pub engine: EngineId,
    pub exe_sha256: String,
    /// The build's own answers (start-up lines, the control, Plinth's table), with the model-independent part of what `--info` said.
    pub build: Level,
    /// Per model, by content id (`sha256:<hex>` when Plinth knows the file's digest, else `file:<size>:<mtime_ns>`).
    pub models: BTreeMap<String, ModelCaps>,
    /// The model [`Caps::get`] looks at first, when the call named one.
    pub focus: Option<String>,
    /// `true` when this answer was read from a valid `plinth-caps.json`, `false` when it was probed now.
    pub from_record: bool,
    /// `true` when `plinth-caps.json` holds exactly this answer now (never in [`Mode::Preview`]).
    pub recorded: bool,
    /// Things that went wrong or were skipped, in words (a probe that could not run, a record that could not be written).
    pub notes: Vec<String>,
}

impl Caps {
    /// The answer for `cap`: the focus model's if the call named one and the engine said something about it, else the build's.
    pub fn get(&self, cap: Cap) -> Fact {
        if let Some(m) = self.focus.as_ref().and_then(|id| self.models.get(id)) {
            if let Some(f) = m.level.facts.get(&cap) {
                if f.state != Tri::Unknown {
                    return f.clone();
                }
            }
        }
        self.build.facts.get(&cap).cloned().unwrap_or_else(Fact::unknown)
    }

    /// The answer for `cap` about one model, with the build's answers behind it.
    pub fn get_for_model(&self, cap: Cap, model_id: &str) -> Fact {
        if let Some(f) = self.models.get(model_id).and_then(|m| m.level.facts.get(&cap)) {
            if f.state != Tri::Unknown {
                return f.clone();
            }
        }
        self.build.facts.get(&cap).cloned().unwrap_or_else(Fact::unknown)
    }

    /// What Plinth should do about `cap`: the answer when there is one, else the capability's unknown policy.
    pub fn enabled(&self, cap: Cap) -> bool {
        match self.get(cap).state {
            Tri::Yes => true,
            Tri::No => false,
            Tri::Unknown => cap.unknown_policy().assume,
        }
    }

    /// The sentence that says what is known about `cap` and why ("the engine said it (...)", "not known: ...").
    pub fn sentence(&self, cap: Cap) -> String {
        sentence_of(cap, &self.get(cap))
    }
}

/// The sentence for one fact: the state, then the deciding evidence or, for an unknown, what Plinth does about it.
pub fn sentence_of(cap: Cap, fact: &Fact) -> String {
    let mut s = match fact.state {
        Tri::Yes => format!("yes: {}", fact.evidence.sentence()),
        Tri::No => format!("no: {}", fact.evidence.sentence()),
        Tri::Unknown => {
            let tried = if fact.evidence == Evidence::None { String::new() } else { format!(" ({})", fact.evidence.sentence()) };
            format!("not known{tried}: {}", cap.unknown_policy().reason)
        }
    };
    for d in &fact.declared {
        s.push_str("; ");
        s.push_str(&d.sentence());
    }
    s
}

/// The facts of `build` ([`Mode::Record`] writes `plinth-caps.json`, [`Mode::Preview`] writes nothing), with Plinth's own table of
/// measurements ([`verified::Table::builtin`]). No model is asked: the facts that need a model file come from [`of_with_model`].
pub fn of(lib: &Library, build: &InstalledBuild, mode: Mode) -> Caps {
    resolve(lib, build, None, mode, &verified::Table::builtin(), &probe::Runner::real())
}

/// [`of`], and the build is also asked about `model` (`exe --info <model> --kv`), which only a Strata build can answer; the answer is kept
/// under the model's content id in the record, so the exe runs once per model and build.
pub fn of_with_model(lib: &Library, build: &InstalledBuild, model: &Path, mode: Mode) -> Caps {
    resolve(lib, build, Some(model), mode, &verified::Table::builtin(), &probe::Runner::real())
}

/// [`of`] / [`of_with_model`] with the table and the way programs are run given: for tests, which count runs and use their own table.
pub fn resolve(lib: &Library, build: &InstalledBuild, model: Option<&Path>, mode: Mode, table: &verified::Table, runner: &probe::Runner) -> Caps {
    let mut notes = Vec::new();
    let now = record::Now::of(build, &mut notes);
    let mut rec = now.as_ref().and_then(|now| record::read_valid(build, now, &mut notes));
    let from_record = rec.is_some();
    let mut dirty = false;
    if rec.is_none() {
        if let Some(now) = &now {
            rec = Some(probe::fresh_record(build, now, runner, &mut notes));
            dirty = true;
        }
    }
    let mut focus = None;
    if let (Some(rec), Some(model)) = (rec.as_mut(), model) {
        if let Some((id, changed)) = probe::ask_model(lib, build, rec, model, runner, &mut notes) {
            focus = Some(id);
            dirty |= changed;
        }
    }
    // `recorded` says the file on disk holds this answer: it was valid and unchanged, or this call wrote it
    let mut recorded = from_record && !dirty;
    if let (Some(rec), true, Mode::Record) = (rec.as_ref().filter(|r| !r.key.exe_sha256.is_empty()), dirty, mode) {
        match record::write(&build.root, rec) {
            Ok(()) => recorded = true,
            Err(e) => notes.push(format!("{} could not be written: {e}", record::RECORD_FILE)),
        }
    }
    let empty = Record::empty();
    let rec = rec.as_ref().unwrap_or(&empty);
    if let Some(f) = rec.features.as_ref().filter(|f| !f.asked) {
        notes.push(format!("the engine could not be asked --features: {}", f.why.as_deref().unwrap_or("no reason given")));
    }
    let exe_sha256 = rec.key.exe_sha256.clone();
    // What a model's `--info` answered "yes" to is also a fact about the build (it reads pictures); a "no" is about that model only.
    let mut build_obs = rec.observations.clone();
    build_obs.extend(rec.models.values().flat_map(|m| m.observations.iter().filter(|o| o.state == Tri::Yes && o.cap == Cap::NativeVision).cloned()));
    let mut build_level = decide(&build_obs, rec.raw.clone(), Some((table, &exe_sha256, rec.key.control_digest.as_deref())));
    for (cap, evidence) in declared_of(build) {
        if let Some(f) = build_level.facts.get_mut(&cap) {
            f.declared.push(evidence);
        }
    }
    let models = rec
        .models
        .iter()
        .map(|(id, m)| {
            // a model's own level holds only what the engine said about that model; everything else is the build's
            let mut level = decide(&m.observations, m.raw.clone(), None);
            level.facts.retain(|_, f| f.state != Tri::Unknown);
            (id.clone(), ModelCaps { file: m.file.clone(), asked: m.asked, why: m.why.clone(), level })
        })
        .collect();
    Caps { engine: build.build.engine, exe_sha256, build: build_level, models, focus, from_record, recorded, notes }
}

/// One capability of `build`, for a plan: what a plan asks is a single fact, and it is asked often (a preview, `--dry-run`, every start).
///
/// * A valid `plinth-caps.json` answers (reading it is cheap).
/// * [`Mode::Record`] with none probes the whole build and writes the record, like [`of`].
/// * [`Mode::Preview`] with none probes only what `cap` needs, in memory and once per process and exe: for a capability the engine states
///   about itself (`NativeVision`, `Mtp`, `Parallel`, `Serve`) that is `--features` alone, with no Python self-test, and the exe is hashed
///   (once) only when the engine did not answer and Plinth's table of measured builds has to be asked. Nothing is written anywhere.
///   Any other capability falls back to the full probe set in memory.
pub fn fact_of(lib: &Library, build: &InstalledBuild, cap: Cap, mode: Mode) -> Fact {
    fact_with(lib, build, cap, mode, &verified::Table::builtin(), &probe::Runner::real())
}

/// [`fact_of`] with the table and the way programs are run given, for tests.
pub fn fact_with(lib: &Library, build: &InstalledBuild, cap: Cap, mode: Mode, table: &verified::Table, runner: &probe::Runner) -> Fact {
    let full = || resolve(lib, build, None, mode, table, runner).get(cap);
    if mode == Mode::Record || build.build.engine != EngineId::Strata || !probe::answered_by_features(cap) {
        return full();
    }
    let mut notes = Vec::new();
    let Some(now) = record::Now::of(build, &mut notes) else { return Fact::unknown() };
    if record::read_valid(build, &now, &mut notes).is_some() {
        return full();
    }
    let at = crate::library::utc_iso(std::time::SystemTime::now());
    let exe = build.server_exe.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let (observations, raw) = match probe::features_cached(build, &now, runner) {
        probe::Features::Answered { line, pairs } => (probe::features_observations(&pairs, &format!("{exe} --features"), &line, &at), pairs),
        probe::Features::CannotBeAsked(_) => (Vec::new(), BTreeMap::new()),
    };
    // what the engine said decides; only when it said nothing about `cap` is the exe hashed and the table asked
    let mut fact = decide(&observations, raw.clone(), None).facts.remove(&cap).unwrap_or_else(Fact::unknown);
    if fact.state == Tri::Unknown {
        let sha = probe::sha256_cached(build, &now, &mut notes);
        fact = decide(&observations, raw, Some((table, &sha, None))).facts.remove(&cap).unwrap_or_else(Fact::unknown);
    }
    for (c, evidence) in declared_of(build) {
        if c == cap {
            fact.declared.push(evidence);
        }
    }
    fact
}

/// What one build's control does with one native pack, for a plan and for the start that follows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackCaps {
    /// [`Cap::NativeVisionKeptByControl`] for this build and this pack.
    pub kept: Fact,
    /// The model name to write into the run config so the control reads the pack as one of its builds (the alias then goes in `aliases`);
    /// `None` when the control does not know the pack and Plinth has no name for it.
    pub family_model_name: Option<String>,
}

/// [`pack_caps_with`] with the real programs.
pub fn pack_caps(lib: &Library, build: &InstalledBuild, pack: &Path, mode: Mode) -> PackCaps {
    pack_caps_with(lib, build, pack, mode, &probe::Runner::real())
}

/// Does `build`'s control keep `--vision` for `pack`, and under which model name? A valid record that holds the answer for this file
/// gives it (reading is cheap). [`Mode::Record`] asks and writes the record, like [`ensure_recorded`]. [`Mode::Preview`] with no recorded
/// answer asks the control this one question in memory, once per process, and writes nothing (the Python test may use a scratch folder
/// in the system's temp folder and removes it).
pub fn pack_caps_with(lib: &Library, build: &InstalledBuild, pack: &Path, mode: Mode, runner: &probe::Runner) -> PackCaps {
    let unknown = |why: &str| PackCaps {
        kept: Fact {
            state: Tri::Unknown,
            evidence: Evidence::ControlSaid { function: "serve.qwen4_kind.extra_args".into(), input: "a native pack".into(), output: why.to_string() },
            at: None,
            declared: Vec::new(),
        },
        family_model_name: None,
    };
    let from_obs = |o: &Observation, raw: &BTreeMap<String, String>| PackCaps {
        kept: Fact { state: o.state, evidence: o.evidence.clone(), at: Some(o.at.clone()), declared: Vec::new() },
        family_model_name: raw.get(probe::FAMILY_NAME_KEY).cloned(),
    };
    if !probe::can_be_asked_about(build.build.engine, pack) || record::control_of(build).is_none() {
        return unknown("this build has no Python and control folder to ask, or this is not a native pack");
    }
    if mode == Mode::Record {
        let caps = of_with_model(lib, build, pack, Mode::Record);
        let model = caps.focus.as_ref().and_then(|id| caps.models.get(id));
        return match model.and_then(|m| m.level.facts.get(&Cap::NativeVisionKeptByControl).map(|f| (f.clone(), m.level.raw.get(probe::FAMILY_NAME_KEY).cloned()))) {
            Some((kept, family_model_name)) => PackCaps { kept, family_model_name },
            None => unknown(&caps.notes.last().cloned().unwrap_or_else(|| "the question did not run".into())),
        };
    }
    let Ok(meta) = std::fs::metadata(pack) else { return unknown("the pack cannot be read") };
    let (size, mtime) = (meta.len(), record::mtime_ns(&meta));
    let mut notes = Vec::new();
    if let Some(now) = record::Now::of(build, &mut notes) {
        if let Some(rec) = record::read_valid(build, &now, &mut notes) {
            // under the digest when Plinth knew it then, or under the file's size and time: the digest may have been found since
            let ids = [probe::model_id(lib, pack, size, mtime), format!("file:{size}:{mtime}")];
            if let Some(m) = ids.iter().find_map(|id| rec.models.get(id)).filter(|m| m.size == size && m.mtime_ns == mtime) {
                if let Some(o) = m.observations.iter().find(|o| o.cap == Cap::NativeVisionKeptByControl) {
                    return from_obs(o, &m.raw);
                }
            }
        }
    }
    match probe::native_kept_cached(lib, build, pack, size, mtime, runner) {
        Some(Ok(rep)) => PackCaps {
            kept: Fact { state: rep.state, evidence: rep.evidence, at: Some(crate::library::utc_iso(std::time::SystemTime::now())), declared: Vec::new() },
            family_model_name: rep.family.map(|(name, _)| name),
        },
        Some(Err(why)) => unknown(&why),
        None => unknown("this build has no Python and control folder to ask, or this is not a native pack"),
    }
}

/// Applies the precedence to every capability: the best deciding observation wins (the engine over the control, the newer of two of the
/// same kind); with none, Plinth's table of measurements (when `measured` gives the table and the exe and control digests to look up);
/// with neither, the answer is unknown, and an observation that ran and could not answer is kept as the evidence of what was tried.
fn decide(observations: &[Observation], raw: BTreeMap<String, String>, measured: Option<(&verified::Table, &str, Option<&str>)>) -> Level {
    let mut facts = BTreeMap::new();
    for cap in Cap::ALL {
        let mut best: Option<&Observation> = None;
        let mut tried: Option<&Observation> = None;
        for o in observations.iter().filter(|o| o.cap == cap) {
            let slot = if o.state == Tri::Unknown { &mut tried } else { &mut best };
            if slot.map_or(true, |b| (o.evidence.rank(), &o.at) >= (b.evidence.rank(), &b.at)) {
                *slot = Some(o);
            }
        }
        let from_obs = |o: &Observation| Fact { state: o.state, evidence: o.evidence.clone(), at: Some(o.at.clone()), declared: Vec::new() };
        let entry = measured.and_then(|(table, exe, control)| table.find(cap, exe, control).map(|e| (e, exe)));
        let fact = match (best, entry, tried) {
            (Some(o), _, _) => from_obs(o),
            (None, Some((e, exe)), _) => Fact { state: e.state, evidence: e.evidence(exe), at: None, declared: Vec::new() },
            (None, None, Some(o)) => from_obs(o),
            (None, None, None) => Fact::unknown(),
        };
        facts.insert(cap, fact);
    }
    Level { facts, raw }
}
/// What the build's own files declare, by capability, for display. `BUILD.json`'s `"vision"` describes the GGUF route's picture reader
/// (`strata-vision.exe`), not the native engine, and it is shown with that sentence so nobody reads it as an answer.
fn declared_of(build: &InstalledBuild) -> Vec<(Cap, Evidence)> {
    let mut out = Vec::new();
    for dir in [&build.bin_dir, &build.root] {
        let path = dir.join("BUILD.json");
        let Some(v) = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok()) else { continue };
        if let Some(value) = v.get("vision").and_then(|x| x.as_str()) {
            out.push((
                Cap::NativeVision,
                Evidence::Declared { file: "BUILD.json".into(), key: "vision".into(), value: format!("{value} (the GGUF route's picture reader, not the native engine)") },
            ));
        }
        break;
    }
    out
}

/// Records the facts of `build` once, for the places that make a trusted build (install, import, update staging): [`of`] in
/// [`Mode::Record`], and nothing else. A failure is in [`Caps::notes`]; it never fails the caller.
pub fn record_build(lib: &Library, build: &InstalledBuild) -> Caps {
    of(lib, build, Mode::Record)
}

/// For the first start of a build: [`of`] (or [`of_with_model`] when `model` is a native `.strata` pack) in [`Mode::Record`], so a build
/// that has no valid record gets one and a model not asked yet is asked once. Only a Strata build is asked about a model.
pub fn ensure_recorded(lib: &Library, build: &InstalledBuild, model: Option<&Path>) -> Caps {
    match model.filter(|m| probe::can_be_asked_about(build.build.engine, m)) {
        Some(m) => of_with_model(lib, build, m, Mode::Record),
        None => of(lib, build, Mode::Record),
    }
}

/// What the engine printed when it started ([`probe::parse_startup`] reads the lines), written into the build's record. This is
/// [`Mode::Record`] by nature: it is called from a real start only. A build with no valid record gets one first. Returns the answer as the
/// record now holds it, or `None` when the lines state nothing or the build cannot be read.
pub fn record_startup(lib: &Library, build: &InstalledBuild, lines: &[String]) -> Option<Caps> {
    let facts = probe::parse_startup(lines.iter().map(String::as_str));
    if facts.is_empty() {
        return None;
    }
    let mut notes = Vec::new();
    let now = record::Now::of(build, &mut notes)?;
    let mut rec = record::read_valid(build, &now, &mut notes).unwrap_or_else(|| probe::fresh_record(build, &now, &probe::Runner::real(), &mut notes));
    let changed = probe::apply_startup(&mut rec, build.build.engine, &facts);
    if (changed || !build.root.join(record::RECORD_FILE).is_file()) && !rec.key.exe_sha256.is_empty() {
        record::write(&build.root, &rec).ok()?;
    }
    Some(of(lib, build, Mode::Preview))
}

#[cfg(test)]
mod tests;
