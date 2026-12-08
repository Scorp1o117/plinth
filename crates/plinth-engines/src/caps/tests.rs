//! The precedence rules on observations alone (no files, no programs). The probes and the record are tested in `tests/caps.rs`.

use super::*;

fn obs(cap: Cap, state: Tri, evidence: Evidence, at: &str) -> Observation {
    Observation { cap, state, evidence, at: at.to_string() }
}

fn engine(line: &str) -> Evidence {
    Evidence::EngineSaid { probe: "p".into(), line: line.into() }
}

fn control(output: &str) -> Evidence {
    Evidence::ControlSaid { function: "f".into(), input: "i".into(), output: output.into() }
}

fn table(state: Tri) -> verified::Table {
    verified::Table::new(vec![verified::Entry { exe_sha256: "aa".into(), control_digest: None, cap: Cap::NativeVision, state, note: "n".into(), proof: "p".into() }])
}

fn fact(observations: &[Observation], measured: Option<&verified::Table>, cap: Cap) -> Fact {
    let level = decide(observations, BTreeMap::new(), measured.map(|t| (t, "aa", None)));
    level.facts[&cap].clone()
}

#[test]
fn the_engine_beats_the_control_which_beats_the_table_which_beats_not_knowing() {
    let t = table(Tri::No);
    let nothing = fact(&[], None, Cap::NativeVision);
    assert_eq!((nothing.state, nothing.evidence), (Tri::Unknown, Evidence::None));
    assert_eq!(fact(&[], Some(&t), Cap::NativeVision).state, Tri::No);
    let by_control = [obs(Cap::NativeVision, Tri::Yes, control("c"), "2026-01-01T00:00:00.000Z")];
    assert_eq!(fact(&by_control, Some(&t), Cap::NativeVision).state, Tri::Yes, "control said > verified");
    let both = [by_control[0].clone(), obs(Cap::NativeVision, Tri::No, engine("e"), "2025-01-01T00:00:00.000Z")];
    let f = fact(&both, Some(&table(Tri::Yes)), Cap::NativeVision);
    assert_eq!((f.state, f.evidence), (Tri::No, engine("e")), "engine said > control said, however old");
}

#[test]
fn of_two_answers_of_the_same_kind_the_newer_wins_and_an_unknown_never_beats_an_answer() {
    let old = obs(Cap::Mtp, Tri::Yes, engine("old"), "2026-01-01T00:00:00.000Z");
    let new = obs(Cap::Mtp, Tri::No, engine("new"), "2026-02-01T00:00:00.000Z");
    assert_eq!(fact(&[old.clone(), new.clone()], None, Cap::Mtp).evidence, engine("new"));
    assert_eq!(fact(&[new.clone(), old.clone()], None, Cap::Mtp).evidence, engine("new"), "the order they are kept in does not matter");
    // a probe that ran and could not answer does not hide a table entry, and shows what was tried when there is nothing else
    let t = table(Tri::No);
    let tried = obs(Cap::NativeVision, Tri::Unknown, control("could not ask"), "2026-03-01T00:00:00.000Z");
    assert_eq!(fact(std::slice::from_ref(&tried), Some(&t), Cap::NativeVision).state, Tri::No);
    let f = fact(std::slice::from_ref(&tried), None, Cap::NativeVision);
    assert_eq!((f.state, f.evidence), (Tri::Unknown, control("could not ask")));
    // an observation of another capability is not mixed in
    assert_eq!(fact(&[old], None, Cap::Serve).state, Tri::Unknown);
}

#[test]
fn a_declaration_is_not_a_kind_of_evidence_that_can_decide() {
    let declared = Evidence::Declared { file: "BUILD.json".into(), key: "vision".into(), value: "gpu-cuda13".into() };
    assert_eq!(declared.rank(), 0);
    assert!(declared.rank() < Evidence::Verified { exe_sha256: String::new(), note: String::new(), proof: String::new() }.rank());
    assert!(declared.sentence().contains("not used to decide"));
    // the resolver never turns a declaration into an observation: it only attaches it to `Fact::declared` (see `tests/caps.rs`)
}

#[test]
fn the_unknown_policy_is_what_enabled_answers_for_an_unknown() {
    let caps = Caps {
        engine: EngineId::Strata,
        exe_sha256: String::new(),
        build: Level::default(),
        models: BTreeMap::new(),
        focus: None,
        from_record: false,
        recorded: false,
        notes: Vec::new(),
    };
    for cap in Cap::ALL {
        assert_eq!(caps.get(cap).state, Tri::Unknown);
        assert_eq!(caps.enabled(cap), cap.unknown_policy().assume, "{cap:?}");
        assert!(caps.sentence(cap).starts_with("not known"), "{}", caps.sentence(cap));
    }
}
