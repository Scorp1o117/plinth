//! The order Plinth recommends engines in, with the engines' own adapters answering (no fakes): on an RTX 50 Basalt first, llama.cpp
//! last; on another NVIDIA card PolyStrata first; on a PC without an NVIDIA card llama.cpp alone. Nothing is installed, downloaded or
//! started: `probe_model` reads headers and the library's records only.

use std::sync::Arc;

use plinth_engines::{
    basalt::BasaltAdapter,
    download::{Downloader, RuntimeDownloader},
    gguf::GgufFacts,
    llama_cpp::LlamaCppAdapter,
    polystrata::PolyStrataAdapter,
    recommend::{self, ModelShape},
    strata::StrataAdapter,
    EngineAdapter, EngineId, GpuFacts, GpuVendor, HardwareFacts, Library, ModelFiles, Support,
};

/// What `probe_model` answers for each engine, from the real adapters, in a library with nothing installed.
fn order(hw: &HardwareFacts, model: &ModelFiles) -> Vec<&'static str> {
    let lib = Library::new(tempfile::tempdir().expect("a temp library").keep());
    let dl: Arc<dyn Downloader> = Arc::new(RuntimeDownloader::new(lib.root()).expect("a downloader"));
    let of = |id: EngineId| -> Option<Arc<dyn EngineAdapter>> {
        match id {
            EngineId::LlamaCpp => Some(Arc::new(LlamaCppAdapter::new(lib.clone(), dl.clone())) as Arc<dyn EngineAdapter>),
            EngineId::Strata => Some(Arc::new(StrataAdapter::new(lib.clone()))),
            EngineId::Polystrata => Some(Arc::new(PolyStrataAdapter::new(lib.clone()))),
            EngineId::Basalt => Some(Arc::new(BasaltAdapter::new(lib.clone()))),
        }
    };
    recommend::engine_order_with(hw, model, &of).iter().map(|c| c.engine.as_str()).collect()
}

fn gpu(name: &str, vendor: GpuVendor, vram_mib: u64, cc: Option<(u32, u32)>) -> GpuFacts {
    GpuFacts { name: name.into(), vendor, vram_total_mib: vram_mib, vram_free_mib: Some(vram_mib / 2), compute_capability: cc, driver_version: Some("621.47".into()) }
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
fn an_rtx50_takes_basalt_polystrata_strata_then_llama_cpp() {
    let hw = facts(gpu("NVIDIA GeForce RTX 5070 Ti", GpuVendor::Nvidia, 16_303, Some((12, 0))));
    let (_t, m) = model("m", "qwen4exp");
    assert_eq!(order(&hw, &m), ["basalt", "polystrata", "strata", "llama_cpp"]);
    assert!(recommend::is_rtx50(&hw));
}

#[test]
fn an_rtx40_takes_polystrata_strata_then_llama_cpp() {
    let hw = facts(gpu("NVIDIA GeForce RTX 4090", GpuVendor::Nvidia, 24_563, Some((8, 9))));
    let (_t, m) = model("m", "qwen4exp");
    // Basalt's gate refuses a card that is not compute capability 12.x: it is not a choice at all here.
    let order = order(&hw, &m);
    assert_eq!(order, ["polystrata", "strata", "llama_cpp"], "no Basalt on an 8.9 card");
    assert!(!recommend::is_rtx50(&hw));
}

#[test]
fn a_pc_without_an_nvidia_card_takes_llama_cpp_only() {
    let hw = facts(gpu("AMD Radeon RX 7900 XTX", GpuVendor::Amd, 24_576, None));
    let (_t, m) = model("m", "qwen4exp");
    assert_eq!(order(&hw, &m), ["llama_cpp"]);
    assert!(!recommend::is_rtx50(&hw));
}

#[test]
fn an_unknown_compute_capability_is_not_an_rtx50() {
    let hw = facts(gpu("NVIDIA GeForce RTX 5070 Ti", GpuVendor::Nvidia, 16_303, None));
    let (_t, m) = model("m", "qwen4exp");
    assert!(!recommend::is_rtx50(&hw), "a capability nobody read is not 12.x");
    // and Basalt's own gate cannot confirm 12.x either, so the order starts at PolyStrata
    let order = order(&hw, &m);
    assert_eq!(order.first().copied(), Some("polystrata"), "{order:?}");
    assert!(!order.contains(&"basalt"));
}

#[test]
fn a_generic_gguf_is_llama_cpp_only_on_any_card() {
    let (_t, m) = model("m", "llama");
    for g in [
        gpu("NVIDIA GeForce RTX 5070 Ti", GpuVendor::Nvidia, 16_303, Some((12, 0))),
        gpu("NVIDIA GeForce RTX 4090", GpuVendor::Nvidia, 24_563, Some((8, 9))),
        gpu("AMD Radeon RX 7900 XTX", GpuVendor::Amd, 24_576, None),
    ] {
        let hw = facts(g);
        assert_eq!(order(&hw, &m), ["llama_cpp"], "the three specialists were built for qwen4exp");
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
        }
    };
    let order = recommend::engine_order_with(&hw, &m, &of);
    let basalt: &Support = &order[0].support;
    assert_eq!(order[0].engine, EngineId::Basalt);
    assert!(basalt.warnings.iter().any(|w| w.contains("Only verified with Qwen4-35B-A3B")), "another file set warns: {:?}", basalt.warnings);
    // the same model on a card without CUDA: the three are refused (no NVIDIA card), so only llama.cpp is left
    let amd = facts(gpu("AMD Radeon RX 7900 XTX", GpuVendor::Amd, 24_576, None));
    assert_eq!(recommend::engine_order_with(&amd, &m, &of).iter().map(|c| c.engine.as_str()).collect::<Vec<_>>(), ["llama_cpp"]);
}
