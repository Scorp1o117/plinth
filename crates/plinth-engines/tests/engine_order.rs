//! The order Plinth recommends engines in, with the engines' own adapters answering (no fakes).
//!
//! On this PC's card class (an RTX 5070 Ti) a Qwen4 GGUF starts with PolyStrata, which reads the files in place; llama.cpp
//! is last. The AMD, Intel and Pascal rows are driven through the same `HardwareFacts` the real probe produces, with the
//! name and vendor Windows reports for those cards. Nothing is installed, downloaded or started: `probe_model` reads
//! headers and the library's records only.

use std::sync::Arc;

use plinth_core::msg::Code;
use plinth_engines::{
    basalt::BasaltAdapter,
    download::{Downloader, RuntimeDownloader},
    gguf::GgufFacts,
    llama_cpp::LlamaCppAdapter,
    ninfer::NinferAdapter,
    polystrata::PolyStrataAdapter,
    recommend::{self, EngineChoice, ModelShape},
    strata::StrataAdapter,
    EngineAdapter, EngineId, GpuFacts, GpuVendor, HardwareFacts, Library, ModelFiles, Support, SupportLevel,
};

/// What the real adapters answer for this model on this PC, best first: each engine, its seat's reason and its support.
fn choices(hw: &HardwareFacts, model: &ModelFiles) -> Vec<EngineChoice> {
    let lib = Library::new(tempfile::tempdir().expect("a temp library").keep());
    let dl: Arc<dyn Downloader> = Arc::new(RuntimeDownloader::new(lib.root()).expect("a downloader"));
    let of = |id: EngineId| -> Option<Arc<dyn EngineAdapter>> {
        match id {
            EngineId::LlamaCpp => Some(Arc::new(LlamaCppAdapter::new(lib.clone(), dl.clone())) as Arc<dyn EngineAdapter>),
            EngineId::Strata => Some(Arc::new(StrataAdapter::new(lib.clone()))),
            EngineId::Polystrata => Some(Arc::new(PolyStrataAdapter::new(lib.clone()))),
            EngineId::Basalt => Some(Arc::new(BasaltAdapter::new(lib.clone()))),
            EngineId::Ninfer => Some(Arc::new(NinferAdapter::new(lib.clone()))),
            EngineId::Kvmem => None,
        }
    };
    recommend::engine_order_with(hw, model, &of)
}

/// What `probe_model` answers for each engine, from the real adapters, in a library with nothing installed.
fn order(hw: &HardwareFacts, model: &ModelFiles) -> Vec<&'static str> {
    choices(hw, model).iter().map(|c| c.engine.as_str()).collect()
}

fn gpu(name: &str, vendor: GpuVendor, vram_mib: u64, cc: Option<(u32, u32)>) -> GpuFacts {
    GpuFacts { name: name.into(), vendor, vram_total_mib: vram_mib, vram_free_mib: Some(vram_mib / 2), compute_capability: cc, driver_version: Some("621.47".into()), uuid: None }
}

fn facts(g: GpuFacts) -> HardwareFacts {
    HardwareFacts { gpus: vec![g], ram_total_bytes: 32 << 30, ram_free_bytes: Some(16 << 30) }
}

/// The model as a `run` reads it: one GGUF file of this architecture (a few bytes; nothing reads it).
fn model(name: &str, arch: &str) -> (tempfile::TempDir, ModelFiles) {
    let t = tempfile::tempdir().expect("a temp folder");
    let path = t.path().join(format!("{name}.gguf"));
    std::fs::write(&path, b"GGUF").expect("a model file");
    let shards = vec![path];
    let facts = GgufFacts { architecture: Some(arch.into()), ..Default::default() };
    (t, ModelFiles { name: name.into(), shards, total_bytes: 4, facts, companions: Vec::new() })
}

#[test]
fn an_rtx50_takes_polystrata_strata_basalt_then_llama_cpp_for_a_gguf() {
    let hw = facts(gpu("NVIDIA GeForce RTX 5070 Ti", GpuVendor::Nvidia, 16_303, Some((12, 0))));
    let (_t, m) = model("m", "qwen4exp");
    assert_eq!(order(&hw, &m), ["polystrata", "strata", "basalt", "llama_cpp"]);
    assert!(recommend::is_blackwell(&hw));
}

#[test]
fn an_rtx40_takes_polystrata_strata_then_llama_cpp() {
    let hw = facts(gpu("NVIDIA GeForce RTX 4090", GpuVendor::Nvidia, 24_563, Some((8, 9))));
    let (_t, m) = model("m", "qwen4exp");
    // Basalt has no kernel for an 8.9 card: it is not a choice at all here.
    assert_eq!(order(&hw, &m), ["polystrata", "strata", "llama_cpp"], "no Basalt on an 8.9 card");
    assert!(!recommend::is_blackwell(&hw));
}

#[test]
fn an_rtx20_takes_strata_then_polystrata_and_llama_cpp() {
    let hw = facts(gpu("NVIDIA GeForce RTX 2080 Ti", GpuVendor::Nvidia, 11_264, Some((7, 5))));
    let (_t, m) = model("m", "qwen4exp");
    assert_eq!(order(&hw, &m), ["strata", "polystrata", "llama_cpp"]);
}

/// Pascal: Strata ships the CUDA 12 package these cards need; PolyStrata ships no CUDA 12 package on Windows and is still
/// listed (its own probe says so) rather than hidden.
#[test]
fn a_pascal_card_lists_strata_first_and_still_lists_polystrata() {
    let hw = facts(gpu("Tesla P40", GpuVendor::Nvidia, 24_576, Some((6, 1))));
    let (_t, m) = model("m", "qwen4exp");
    assert_eq!(order(&hw, &m), ["strata", "polystrata", "llama_cpp"]);
}

#[test]
fn an_amd_card_gets_the_two_hip_engines() {
    // RDNA 3: Strata's HIP package is the maintainer-tested one, PolyStrata ships one too.
    let hw = facts(gpu("AMD Radeon RX 7900 XTX", GpuVendor::Amd, 24_576, None));
    let (_t, m) = model("m", "qwen4exp");
    assert_eq!(order(&hw, &m), ["strata", "polystrata", "llama_cpp"]);
    // RDNA 2: neither has a validated run, so llama.cpp's Vulkan build leads.
    let hw = facts(gpu("AMD Radeon RX 6800 XT", GpuVendor::Amd, 16_384, None));
    assert_eq!(order(&hw, &m), ["llama_cpp", "strata", "polystrata"]);
    // RDNA 1: only PolyStrata ships a Windows package for it.
    let hw = facts(gpu("AMD Radeon RX 5700 XT", GpuVendor::Amd, 8_192, None));
    assert_eq!(order(&hw, &m), ["polystrata", "llama_cpp", "strata"]);
}

#[test]
fn an_intel_arc_gets_strata_then_llama_cpp() {
    let hw = facts(gpu("Intel Arc Pro B70 Graphics", GpuVendor::Intel, 32_768, None));
    let (_t, m) = model("m", "qwen4exp");
    assert_eq!(order(&hw, &m), ["strata", "llama_cpp"]);
    let hw = facts(gpu("Intel Arc B580 Graphics", GpuVendor::Intel, 12_288, None));
    // Strata's SYCL package covers BMG-G31 alone; another Arc keeps it listed with the reason instead of hiding it
    assert_eq!(order(&hw, &m), ["llama_cpp", "strata"]);
    // an integrated Intel GPU has no specialist package at all
    let hw = facts(gpu("Intel(R) UHD Graphics 770", GpuVendor::Intel, 4_096, None));
    assert_eq!(order(&hw, &m), ["llama_cpp"]);
}

#[test]
fn an_unknown_compute_capability_is_not_blackwell() {
    let hw = facts(gpu("NVIDIA GeForce RTX 5070 Ti", GpuVendor::Nvidia, 16_303, None));
    let (_t, m) = model("m", "qwen4exp");
    assert!(!recommend::is_blackwell(&hw), "a capability nobody read is not 12.x");
    // The general Vulkan build leads while no compatible CUDA package is known.
    let order = order(&hw, &m);
    assert_eq!(order, ["llama_cpp", "polystrata", "strata"], "{order:?}");
    assert!(!order.contains(&"basalt"));
}

/// The standing policy, since #107 ("A model is not bound to an engine"): an engine is offered for a model by what its own
/// package can run, never by the model's identity or family. A plain GGUF of a family no specialist documents is therefore
/// offered to every engine that reads a GGUF on this card; llama.cpp leads only because it reads the file without a
/// conversion, and each specialist stays listed with `engine_choice_unlisted` as its reason.
#[test]
fn a_generic_gguf_is_offered_to_every_gguf_engine_on_any_card() {
    let (_t, m) = model("m", "llama");
    // the same file set of a family every specialist documents, for the "nothing was taken away" half of the test
    let (_u, documented) = model("m", "qwen4exp");
    let cases: &[(&str, GpuFacts, &[&str], &[&str])] = &[
        (
            "RTX 5070 Ti",
            gpu("NVIDIA GeForce RTX 5070 Ti", GpuVendor::Nvidia, 16_303, Some((12, 0))),
            &["llama_cpp", "polystrata", "strata", "basalt"],
            &["polystrata", "strata", "basalt", "llama_cpp"],
        ),
        ("RTX 4090", gpu("NVIDIA GeForce RTX 4090", GpuVendor::Nvidia, 24_563, Some((8, 9))), &["llama_cpp", "polystrata", "strata"], &["polystrata", "strata", "llama_cpp"]),
        ("RX 7900 XTX", gpu("AMD Radeon RX 7900 XTX", GpuVendor::Amd, 24_576, None), &["llama_cpp", "strata", "polystrata"], &["strata", "polystrata", "llama_cpp"]),
        ("Arc B580", gpu("Intel(R) Arc(TM) B580 Graphics", GpuVendor::Intel, 12_288, None), &["llama_cpp", "strata"], &["llama_cpp", "strata"]),
    ];
    for (card, g, want, want_documented) in cases {
        let hw = facts(g.clone());
        let offered = choices(&hw, &m);
        let names: Vec<&str> = offered.iter().map(|c| c.engine.as_str()).collect();
        assert_eq!(names, *want, "{card}: a family the specialist does not document does not remove it");
        // llama.cpp leads, and says why: it reads the GGUF in place, where the specialists would convert it
        assert_eq!(offered[0].engine, EngineId::LlamaCpp, "{card}");
        assert_eq!(offered[0].reason.code, Code::EngineChoiceFallback, "{card}: llama.cpp leads because it reads the file without a conversion");
        // every other engine is still offered, with the reason it is not the first: the family is not one it documents
        for c in &offered[1..] {
            assert_ne!(c.support.level, SupportLevel::Unsupported, "{card}: {} is still offerable: {:?}", c.engine.as_str(), c.support.reasons);
            assert_eq!(c.reason.code, Code::EngineChoiceUnlisted, "{card}: {} keeps its seat with the unlisted reason", c.engine.as_str());
        }
        // the card offers a documented family of the same shape the same engines: only the leader moved, so no engine was
        // refused for the model's identity
        let documented_order: Vec<&str> = choices(&hw, &documented).iter().map(|c| c.engine.as_str()).collect();
        assert_eq!(documented_order, *want_documented, "{card}");
        let mut mine = names.clone();
        let mut theirs = documented_order.clone();
        mine.sort_unstable();
        theirs.sort_unstable();
        assert_eq!(mine, theirs, "{card}: the same engines are offered either way");
    }
}

#[test]
fn a_native_pack_is_strata_only() {
    let t = tempfile::tempdir().expect("a temp folder");
    let pack = t.path().join("m.strata");
    std::fs::write(&pack, b"pack").expect("a pack");
    let ple = t.path().join("Qwen4-35B-A3B-PLE-Q4.gguf");
    std::fs::write(&ple, b"GGUF").expect("a PLE table");
    // the four tokenizer files the Strata control server reads next to the pack
    std::fs::create_dir_all(t.path().join("tokenizer")).expect("a tokenizer folder");
    let companions = plinth_engines::qwen4::NATIVE_TOKENIZER
        .iter()
        .map(|pin| {
            let p = t.path().join("tokenizer").join(pin.file_name());
            std::fs::write(&p, pin.name.as_bytes()).expect("a tokenizer file");
            p
        })
        .collect::<Vec<_>>();
    let m = ModelFiles { name: "m".into(), shards: vec![pack, ple], total_bytes: 8, facts: GgufFacts { architecture: Some("qwen4exp".into()), ..Default::default() }, companions };
    assert!(ModelShape::of(&m).native_pack);
    let hw = facts(gpu("NVIDIA GeForce RTX 5070 Ti", GpuVendor::Nvidia, 16_303, Some((12, 0))));
    // only Strata reads a .strata pack, and llama.cpp cannot be the fallback for it
    assert_eq!(order(&hw, &m), ["strata"]);
}

/// The order does not change a support level: a warning (another quantization) leaves the engine in, a refusal takes it out.
#[test]
fn warnings_stay_and_refusals_leave() {
    let hw = facts(gpu("NVIDIA GeForce RTX 5070 Ti", GpuVendor::Nvidia, 16_303, Some((12, 0))));
    let (_t, m) = model("m", "qwen4exp");
    let lib = Library::new(tempfile::tempdir().expect("a temp library").keep());
    let of = |id: EngineId| -> Option<Arc<dyn EngineAdapter>> {
        match id {
            EngineId::LlamaCpp => {
                let dl: Arc<dyn Downloader> = Arc::new(RuntimeDownloader::new(lib.root()).expect("a downloader"));
                Some(Arc::new(LlamaCppAdapter::new(lib.clone(), dl)) as Arc<dyn EngineAdapter>)
            }
            EngineId::Strata => Some(Arc::new(StrataAdapter::new(lib.clone()))),
            EngineId::Polystrata => Some(Arc::new(PolyStrataAdapter::new(lib.clone()))),
            EngineId::Basalt => Some(Arc::new(BasaltAdapter::new(lib.clone()))),
            EngineId::Ninfer => Some(Arc::new(NinferAdapter::new(lib.clone()))),
            EngineId::Kvmem => None,
        }
    };
    let order = recommend::engine_order_with(&hw, &m, &of);
    // PolyStrata leads on Blackwell for a GGUF, and the file set is a warning on every specialist that reads it
    assert_eq!(order[0].engine, EngineId::Polystrata);
    let basalt: &Support = &order.iter().find(|c| c.engine == EngineId::Basalt).expect("Basalt is listed for a Qwen4 GGUF").support;
    assert!(basalt.warnings.iter().any(|w| w.contains("Only verified with Qwen4-35B-A3B")), "another file set warns: {:?}", basalt.warnings);
    // and the same model on an AMD card keeps both HIP engines
    let amd = facts(gpu("AMD Radeon RX 7900 XTX", GpuVendor::Amd, 24_576, None));
    assert_eq!(recommend::engine_order_with(&amd, &m, &of).iter().map(|c| c.engine.as_str()).collect::<Vec<_>>(), ["strata", "polystrata", "llama_cpp"]);
}
