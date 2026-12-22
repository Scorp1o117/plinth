//! Every model is offered to Strata, PolyStrata and Basalt: a file outside the one they were verified with is a
//! warning before the start, and the engine decides. Only a file the engine cannot be given at all is refused, and
//! that refusal names the file.

use std::path::{Path, PathBuf};

use plinth_engines::{
    basalt::BasaltAdapter, polystrata::PolyStrataAdapter, qwen4, strata::StrataAdapter, EngineAdapter, GpuFacts, GpuVendor, HardwareFacts, Library, ModelFiles, SupportLevel,
};

/// A PC that passes the NVIDIA gates of all three engines.
fn a_pc_with_an_nvidia_card() -> HardwareFacts {
    HardwareFacts {
        gpus: vec![GpuFacts {
            name: "RTX 5070 Ti".into(),
            vendor: GpuVendor::Nvidia,
            vram_total_mib: 16_303,
            vram_free_mib: None,
            compute_capability: Some((12, 0)),
            driver_version: Some("621.40".into()),
            uuid: None,
        }],
        ram_total_bytes: 32 << 30,
        ram_free_bytes: None,
    }
}

/// A GGUF file of no particular model. Only its header facts decide what Plinth warns about; the file itself is
/// never read by a probe.
fn another_model(dir: &Path) -> ModelFiles {
    let f = dir.join("llama-q4.gguf");
    std::fs::write(&f, b"GGUF").unwrap();
    ModelFiles {
        name: "llama".into(),
        shards: vec![f],
        total_bytes: 4,
        facts: plinth_engines::gguf::GgufFacts { architecture: Some("llama".into()), block_count: Some(32), ..Default::default() },
        companions: vec![],
    }
}

#[test]
fn a_model_outside_the_verified_set_is_offered_to_all_three_engines_with_a_warning() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path());
    let hw = a_pc_with_an_nvidia_card();
    let m = another_model(t.path());
    let adapters: [(String, Box<dyn EngineAdapter>); 3] = [
        ("Strata".into(), Box::new(StrataAdapter::new(lib.clone()))),
        ("PolyStrata".into(), Box::new(PolyStrataAdapter::new(lib.clone()))),
        ("Basalt".into(), Box::new(BasaltAdapter::new(lib.clone()))),
    ];
    for (name, a) in adapters {
        let s = a.probe_model(&m, &hw);
        assert_ne!(s.level, SupportLevel::Unsupported, "{name} refused the model: {:?}", s.reasons);
        let w = s.warnings.join(" ");
        assert!(w.contains("Only verified with Qwen4-35B-A3B"), "{name}: {w}");
        assert!(w.contains("may not run this model"), "{name}: {w}");
    }
}

#[test]
fn a_missing_file_the_engine_reads_is_still_refused_and_named() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path());
    let hw = a_pc_with_an_nvidia_card();
    // a Strata native pack without its PLE table next to it
    let pack = t.path().join("m.strata");
    std::fs::write(&pack, b"x").unwrap();
    let native = ModelFiles {
        name: "m".into(),
        shards: vec![pack.clone()],
        total_bytes: 1,
        facts: Default::default(),
        companions: vec![PathBuf::from("nothing.tokenizer.json")],
    };
    let s = StrataAdapter::new(lib.clone()).probe_model(&native, &hw);
    assert_eq!(s.level, SupportLevel::Unsupported);
    assert!(s.reasons[0].contains(qwen4::NATIVE_PLE.file_name()), "the missing PLE table is named: {:?}", s.reasons);
    // the same pack given to the two engines that read GGUF files
    for a in [Box::new(PolyStrataAdapter::new(lib.clone())) as Box<dyn EngineAdapter>, Box::new(BasaltAdapter::new(lib.clone()))] {
        let s = a.probe_model(&native, &hw);
        assert_eq!(s.level, SupportLevel::Unsupported);
        assert!(s.reasons[0].contains("Strata native pack") && s.reasons[0].contains("m.strata"), "{:?}", s.reasons);
    }
}
