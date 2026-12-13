//! Issue #290: an instance of a model uses the model's own vision choice. An instance record has no
//! `mmproj` field of its own, so the start reads the model's saved setting (a file chosen by hand, or
//! images turned off) exactly as `plinth run` and the app do. This prepares a real llama.cpp launch
//! with a fake build: no engine is started, no GPU is touched.

use std::path::{Path, PathBuf};

use plinth_engines::gateway::{Gateway, GatewayConfig};
use plinth_engines::host::EngineHost;
use plinth_engines::instances::{EngineRef, Instance, InstanceLauncher, LaunchParams, ModelRef};
use plinth_engines::library::Library;
use plinth_engines::manage::{library_factory, HostManager};
use plinth_engines::types::{Backend, CacheType, ConversationCache, EngineId, MmprojChoice};
use plinth_engines::HardwareFacts;

/// A minimal GGUF header: llama facts a plan reads, and one tensor.
fn gguf(path: &Path) {
    fn s(out: &mut Vec<u8>, v: &str) {
        out.extend((v.len() as u64).to_le_bytes());
        out.extend(v.as_bytes());
    }
    let mut b = b"GGUF".to_vec();
    b.extend(3u32.to_le_bytes());
    b.extend(1u64.to_le_bytes());
    b.extend(2u64.to_le_bytes());
    s(&mut b, "general.architecture");
    b.extend(8u32.to_le_bytes());
    s(&mut b, "llama");
    s(&mut b, "llama.block_count");
    b.extend(4u32.to_le_bytes());
    b.extend(4u32.to_le_bytes());
    s(&mut b, "t");
    b.extend(2u32.to_le_bytes());
    b.extend(4u64.to_le_bytes());
    b.extend(4u64.to_le_bytes());
    b.extend(0u32.to_le_bytes());
    b.extend(0u64.to_le_bytes());
    b.resize(b.len().div_ceil(32) * 32, 0);
    b.extend(vec![7u8; 64]);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, b).unwrap();
}

fn put_model(lib: &Library) -> (String, PathBuf, PathBuf) {
    let dir = lib.root().join("models").join("o").join("vis").join("main");
    let quant = dir.join("UD-Q4_K_XL");
    let model = quant.join("vis-00001-of-00002.gguf");
    gguf(&model);
    gguf(&quant.join("vis-00002-of-00002.gguf"));
    // the shared projector at the revision root
    let projector = dir.join("mmproj-BF16.gguf");
    gguf(&projector);
    (format!("o/vis/main/UD-Q4_K_XL/{}", model.file_name().unwrap().to_string_lossy()), projector, model)
}

fn install_fake_llama(lib: &Library) {
    let build = lib.engines_dir(EngineId::LlamaCpp).join("b12971-cpu");
    std::fs::create_dir_all(&build).unwrap();
    std::fs::write(build.join("llama-server.exe"), b"not started by this test").unwrap();
    std::fs::write(
        build.join("engine.json"),
        serde_json::json!({
            "engine": "llama_cpp", "version": "b12971", "backend": "cpu", "commit": "b9fcf77a4",
            "mode": "downloaded", "external_dir": null, "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z"
        })
        .to_string(),
    )
    .unwrap();
}

#[test]
fn a_prepared_instance_reads_the_models_saved_projector() {
    let d = tempfile::tempdir().unwrap();
    let lib = Library::new(d.path().join("lib"));
    install_fake_llama(&lib);
    let (id, projector, model_path) = put_model(&lib);
    let store = plinth_engines::modelmeta::ModelStore::new(&lib);
    store.set_mmproj(&id, plinth_engines::modelmeta::MmprojSetting::File { file: format!("o/vis/main/{}", projector.file_name().unwrap().to_string_lossy()) }).unwrap();

    let def = Instance::new(
        "vis",
        None,
        EngineRef::new(EngineId::LlamaCpp, "b12971", Backend::Cpu, Some("b9fcf77a4".into())),
        ModelRef { sha256: None, library_id: id.clone(), name: "vis-00001-of-00002.gguf".into(), size_bytes: std::fs::metadata(&model_path).unwrap().len(), shards: 2 },
        LaunchParams::default(),
    );

    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async move {
        let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), ..Default::default() }).await.unwrap();
        let host = std::sync::Arc::new(EngineHost::new(lib.clone(), gw));
        let manager = HostManager::attach(&host, library_factory(lib.clone()));
        manager.set_hardware_override(Some(HardwareFacts { gpus: Vec::new(), ram_total_bytes: 32 << 30, ram_free_bytes: Some(20 << 30) }));
        let launch = manager.prepare(&def).await.expect("the instance prepares");
        assert_eq!(launch.prepared.options.mmproj, Some(MmprojChoice::File(projector.clone())), "the model's saved projector is the launch's");
        assert_eq!(launch.prepared.artifacts.get("mmproj"), Some(&projector), "it is part of the prepared inputs");
        drop(launch);
        // the choice is the model's, not the instance record's: turning images off in `models vision` turns them off here
        store.set_mmproj(&id, plinth_engines::modelmeta::MmprojSetting::Off).unwrap();
        let off = manager.prepare(&def).await.expect("the instance prepares with images off");
        assert_eq!(off.prepared.options.mmproj, Some(MmprojChoice::Off));
        assert_eq!(off.prepared.artifacts.get("mmproj"), None, "nothing reads a projector the person turned off");
        drop(off);
        // automatic is automatic here too: the revision's shared projector is found from the quantisation folder
        store.set_mmproj(&id, plinth_engines::modelmeta::MmprojSetting::Auto).unwrap();
        let auto = manager.prepare(&def).await.expect("the instance prepares automatically");
        assert_eq!(auto.prepared.options.mmproj, None);
        assert_eq!(auto.prepared.artifacts.get("mmproj"), Some(&projector), "the revision's shared projector is part of the inputs");
        drop(auto);
        // the model's choice and the record's own tuning are one launch (issue #288): neither one replaces the other
        store.set_mmproj(&id, plinth_engines::modelmeta::MmprojSetting::File { file: format!("o/vis/main/{}", projector.file_name().unwrap().to_string_lossy()) }).unwrap();
        let tuned = Instance::new(
            "vis-tuned",
            None,
            EngineRef::new(EngineId::LlamaCpp, "b12971", Backend::Cpu, Some("b9fcf77a4".into())),
            ModelRef { sha256: None, library_id: id.clone(), name: "vis-00001-of-00002.gguf".into(), size_bytes: std::fs::metadata(&model_path).unwrap().len(), shards: 2 },
            LaunchParams {
                threads: Some(6),
                cache_type: Some(CacheType::Q8_0),
                tuning: Some(serde_json::json!({ "conversation_cache_mib": "auto" })),
                ..Default::default()
            },
        );
        let launch = manager.prepare(&tuned).await.expect("the tuned instance prepares");
        assert_eq!(launch.prepared.options.mmproj, Some(MmprojChoice::File(projector.clone())), "the model's projector is still the launch's");
        assert_eq!(launch.prepared.artifacts.get("mmproj"), Some(&projector), "and it is still part of the prepared inputs");
        assert_eq!(launch.prepared.options.tuning.threads, Some(6), "the record's threads survive");
        assert_eq!(launch.prepared.options.tuning.cache_type, Some(CacheType::Q8_0), "the record's cache type survives");
        assert_eq!(launch.prepared.options.tuning.conversation_cache_mib, Some(ConversationCache::Auto), "the record's conversation cache survives");
    });
}
