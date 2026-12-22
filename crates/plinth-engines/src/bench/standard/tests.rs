use super::*;
use crate::hardware::{GpuFacts, GpuVendor, HardwareFacts};
use crate::types::{Backend, BuildRef, PresetId};
use std::path::Path;

fn sample(target: u64, d: f64) -> Reading {
    let mut r = Reading::default();
    r.event(&json!({"choices":[{"text":""}]}), 1.);
    r.event(&json!({"choices":[{"text":"never exported"}]}), 12.1255 + d);
    r.event(&json!({"choices":[{"text":"last"}]}), 1012.1255 + d);
    r.event(&json!({"usage":{"prompt_tokens":target,"completion_tokens":256},"timings":{"prompt_per_second":1200.+d,"predicted_per_second":55.-d}}),9000.);
    r
}
fn rounds(t: u64) -> Vec<Value> {
    [1., -1., 0.].map(|d| sample(t, d).round(t)).to_vec()
}

#[test]
fn strict_counts_sources_and_median() {
    let good = case(512, rounds(512), vec![], false);
    assert_eq!(good["comparable"], true);
    assert_eq!(
        good["median"],
        json!({"prefill_tps":1200.,"decode_tps":55.,"ttft_ms":12.1255})
    );
    for reason in [
        "custom",
        "missing_metadata",
        "unknown_settings",
        "cache_enabled",
        "thinking_enabled",
        "warmup_failed",
    ] {
        assert_eq!(
            case(512, rounds(512), vec![reason], false)["comparable"],
            false
        );
    }
    for (n, expected) in [
        (Some(255), "early_stop"),
        (None, "missing_counts"),
        (Some(257), "output_mismatch"),
    ] {
        let mut r = sample(512, 0.);
        r.generated = n;
        let mut rs = rounds(512);
        rs[1] = r.round(512);
        let result = case(512, rs, vec![], false);
        assert_eq!(result["comparable"], false);
        assert_eq!(result["issues"][0], expected);
        assert!(result["median"]["ttft_ms"].is_null());
    }
    let mut r = sample(511, 0.);
    r.engine = None;
    let row = r.round(512);
    assert_eq!(row["issues"][0], "input_mismatch");
    assert_eq!(row["decode_tps"], 255.);
    let mut rs = rounds(512);
    rs[1] = row;
    assert!(
        case(512, rs, vec![], false)["issues"]
            .as_array()
            .unwrap()
            .contains(&json!("mixed_sources"))
    );
    let empty = Reading::default().round(512);
    for k in [
        "prompt_tokens",
        "generated_tokens",
        "ttft_ms",
        "prefill_tps",
        "decode_tps",
    ] {
        assert!(empty[k].is_null());
    }
    let synthetic = case(512, rounds(512), vec![], true);
    assert_eq!(synthetic["status"], "complete");
    assert_eq!(synthetic["comparable"], false);
    assert!(!synthetic["median"]["ttft_ms"].is_null(), "complete synthetic data still keeps its descriptive median");
}

#[test]
fn missing_readings_are_not_counted_in_the_median() {
    let mut rs = rounds(512);
    let mut broken = sample(512, 0.);
    broken.engine = None;
    broken.first = None;
    rs[1] = broken.round(512);
    let res = case(512, rs, vec![], false);
    assert_eq!(res["status"], "partial");
    assert_eq!(res["comparable"], false);
    assert_eq!(res["median"], json!({"ttft_ms":null,"prefill_tps":null,"decode_tps":null}));
    assert!(res["issues"].as_array().unwrap().contains(&json!("missing_metrics")));
    assert_eq!(res["rounds"][1]["ttft_ms"], Value::Null);
}

#[test]
fn cpu_names_keep_the_generation_and_reject_private_words() {
    assert_eq!(
        chip("12th Gen Intel(R) Core(TM) i7-12700K"),
        Some("12th Gen Intel Core i7-12700K".into())
    );
    assert_eq!(
        chip("13th Gen Intel(R) Core(TM) i9-13900K @ 3.00GHz"),
        Some("13th Gen Intel Core i9-13900K".into())
    );
    assert_eq!(chip("AMD Ryzen Threadripper 3970X 32-Core Processor"), Some("AMD Ryzen Threadripper 3970X 32-Core Processor".into()));
    assert!(chip("12th Gen Intel Core i7-12700K serial").is_none());
    assert!(chip("NVIDIA GPU-serial").is_none());
}

#[tokio::test]
async fn loopback_and_cancel() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let (mut s, _) = l.accept().await.unwrap();
        let mut buf = vec![0; 8192];
        let mut used = 0;
        while !String::from_utf8_lossy(&buf[..used]).contains("stream_options") {
            let n = s.read(&mut buf[used..]).await.unwrap();
            assert!(n > 0);
            used += n;
        }
        let body = "data: {\"choices\":[{\"text\":\"hello\"}]}\n\ndata: {\"usage\":{\"prompt_tokens\":512,\"completion_tokens\":256},\"timings\":{\"prompt_per_second\":500,\"predicted_per_second\":42}}\n\ndata: [DONE]\n\n";
        s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{}",body.len(),body).as_bytes()).await.unwrap();
    });
    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap();
    let (tx, mut rx) = watch::channel(false);
    let row = request(&client, port, "demo", "words", 256, &mut rx)
        .await
        .round(512);
    server.await.unwrap();
    assert_eq!(row["issues"], json!([]));
    assert_eq!(row["speed_source"], "engine");
    assert_eq!(
        request(&client, port, "demo", "words", 256, &mut rx)
            .await
            .issues,
        vec!["request_failed"]
    );
    tx.send(true).unwrap();
    assert_eq!(
        request(&client, port, "demo", "words", 256, &mut rx)
            .await
            .issues,
        vec!["cancelled"]
    );
}

#[test]
fn cache_evidence_and_reasoning() {
    let mut m = sample(512, 0.);
    assert!(!m.cache_verified());
    m.event(&json!({"timings":{"prompt_n":512}}), 10000.);
    assert!(m.cache_verified());
    m.event(
        &json!({"timings":{"cache_n":15},"choices":[{"reasoning_content":"hidden"}]}),
        10100.,
    );
    assert!(m.issues.contains(&"cache_enabled") && m.issues.contains(&"thinking_enabled"));
    assert!(!m.round(512).to_string().contains("hidden"));
}

#[test]
fn launch_projection_rejects_untyped_values() {
    let args="-t 8 -ngl 32 -np 1 -b 1024 -fa on --cache-type-k f16 --cache-type-v f16 --alias private --key secret".split_whitespace().map(String::from).collect::<Vec<_>>();
    assert_eq!(
        project_flags(&args),
        json!({"n_threads":8,"n_gpu_layers":32,"total_slots":1,"n_batch":1024,"flash_attn":true,"cache_type_k":"f16","cpu_moe":"off"})
    );
    let bad = project_flags(&[
        "-t".into(),
        "private".into(),
        "--cache-type-k".into(),
        "secret".into(),
    ]);
    assert!(bad["n_threads"].is_null());
    assert!(bad["cache_type_k"].is_null());
    assert_eq!(bad["cpu_moe"], json!("off"));
    assert!(!bad.to_string().contains("private"));
    assert!(!bad.to_string().contains("secret"));
}

#[test]
fn cpu_expert_offload_projection_is_typed_or_unknown() {
    let flags = |args: &str| {
        project_flags(&args.split_whitespace().map(String::from).collect::<Vec<_>>())
    };
    assert_eq!(flags("-t 8 -ngl 99")["cpu_moe"], json!("off"));
    assert_eq!(flags("-t 8 -ngl 99 --cpu-moe")["cpu_moe"], json!("all"));
    assert_eq!(flags("-t 8 -ngl 99 --n-cpu-moe 12")["cpu_moe"], json!(12));
    assert_eq!(flags("-t 8 -ngl 99 --n-cpu-moe 0")["cpu_moe"], json!("off"));
    assert!(flags("-t 8 -ngl 99 --n-cpu-moe")["cpu_moe"].is_null());
    assert!(flags("-t 8 -ngl 99 --n-cpu-moe twelve")["cpu_moe"].is_null());
    assert!(flags("-t 8 -ngl 99 --n-cpu-moe=12")["cpu_moe"].is_null());
    assert!(flags("-t 8 -ngl 99 --cpu-moe=1")["cpu_moe"].is_null());
}

#[test]
fn cpu_expert_offload_follows_effective_settings_and_keeps_user_choice() {
    let root = Path::new("fixture");
    let make = |options: crate::types::LaunchOptions| RunInfo {
        engine: EngineId::LlamaCpp,
        build: BuildRef {
            engine: EngineId::LlamaCpp,
            version: "b1234".into(),
            backend: Backend::Cpu,
        },
        commit: None,
        model_name: "hidden-name".into(),
        model_path: root.join("models/Qwen/Qwen3-8B-GGUF/main/demo-Q4_K_M.gguf"),
        model_library_id: None,
        options,
        preset: PresetId::Balanced,
        hardware: HardwareFacts {
            ram_total_bytes: 32 << 30,
            ram_free_bytes: None,
            gpus: vec![],
        },
        origin: crate::host::LoadOrigin::Manual,
        port: 0,
        alias: "hidden-alias".into(),
        instance: "hidden-instance".into(),
        ready_ms: 0,
        generation: 1,
    };
    let props_with = |cpu_moe: Option<Value>| {
        let mut p = json!({
            "default_generation_settings": {"n_ctx": 16384},
            "n_gpu_layers": "all", "n_threads": 8, "n_batch": 512, "flash_attn": true,
            "cache_type_k": "f16", "cache_type_v": "f16", "total_slots": 1
        });
        if let Some(value) = cpu_moe {
            p["cpu_moe"] = value;
        }
        p
    };
    let automatic = make(crate::types::LaunchOptions::default());
    assert!(automatic.options.n_cpu_moe.is_none());

    let (report, issues) = metadata(
        root,
        &automatic,
        &props_with(Some(json!("off"))),
        Some("AMD Example 123".into()),
        false,
    );
    assert!(issues.is_empty(), "{issues:?}");
    assert_eq!(report["settings"]["cpu_moe"], json!("off"));
    assert_eq!(report["settings"]["custom"], false);
    assert_eq!(case(512, rounds(512), issues, false)["comparable"], true);

    for enabled in [json!(12), json!("all")] {
        let (report, issues) = metadata(
            root,
            &automatic,
            &props_with(Some(enabled.clone())),
            Some("AMD Example 123".into()),
            false,
        );
        assert_eq!(issues, vec!["custom"], "{enabled}");
        assert_eq!(report["settings"]["cpu_moe"], enabled);
        assert_eq!(report["settings"]["custom"], true);
        let result = case(512, rounds(512), issues, false);
        assert_eq!(result["status"], "complete");
        assert_eq!(result["comparable"], false);
    }

    for unknown in [
        None,
        Some(json!("bogus")),
        Some(json!(true)),
        Some(json!(false)),
        Some(json!(-1)),
    ] {
        let (report, issues) = metadata(
            root,
            &automatic,
            &props_with(unknown.clone()),
            Some("AMD Example 123".into()),
            false,
        );
        assert!(issues.contains(&"unknown_settings"), "{unknown:?}: {issues:?}");
        assert_eq!(report["settings"]["cpu_moe"], Value::Null);
        assert_eq!(case(512, rounds(512), issues, false)["comparable"], false);
    }

    let explicit = make(crate::types::LaunchOptions {
        n_cpu_moe: Some(12),
        ..Default::default()
    });
    let (report, issues) = metadata(
        root,
        &explicit,
        &props_with(Some(json!("off"))),
        Some("AMD Example 123".into()),
        false,
    );
    assert_eq!(issues, vec!["custom"]);
    assert_eq!(report["settings"]["cpu_moe"], json!("off"));
    assert_eq!(report["settings"]["custom"], true);

    let explicit_all = make(crate::types::LaunchOptions {
        cpu_moe_all: true,
        ..Default::default()
    });
    let (_, issues) = metadata(
        root,
        &explicit_all,
        &props_with(Some(json!("off"))),
        Some("AMD Example 123".into()),
        false,
    );
    assert_eq!(issues, vec!["custom"]);

    let projected = |args: &str| {
        let flags = project_flags(&args.split_whitespace().map(String::from).collect::<Vec<_>>());
        let mut p = json!({"default_generation_settings": {"n_ctx": 16384}});
        for (key, value) in flags.as_object().unwrap() {
            p[key] = value.clone();
        }
        p
    };
    let base = "-t 8 -ngl 99 -b 512 -np 1 -fa on --cache-type-k f16 --cache-type-v f16";
    let (_, issues) = metadata(
        root,
        &automatic,
        &projected(base),
        Some("AMD Example 123".into()),
        false,
    );
    assert!(issues.is_empty(), "{issues:?}");
    let (report, issues) = metadata(
        root,
        &automatic,
        &projected(&format!("{base} --n-cpu-moe 12")),
        Some("AMD Example 123".into()),
        false,
    );
    assert_eq!(issues, vec!["custom"]);
    assert_eq!(report["settings"]["gpu_layers"], json!("all"));
    assert_eq!(report["settings"]["cpu_moe"], json!(12));
    assert_eq!(case(512, rounds(512), issues, false)["comparable"], false);
}

#[test]
fn automatic_devices_are_not_custom_but_explicit_devices_are() {
    let root = Path::new("fixture");
    let make = |devices| RunInfo {
        engine: EngineId::LlamaCpp,
        build: BuildRef {
            engine: EngineId::LlamaCpp,
            version: "b1234".into(),
            backend: Backend::Cpu,
        },
        commit: None,
        model_name: "hidden-name".into(),
        model_path: root.join("models/Qwen/Qwen3-8B-GGUF/main/demo-Q4_K_M.gguf"),
        model_library_id: None,
        options: crate::types::LaunchOptions {
            tuning: crate::types::Tuning { devices, ..Default::default() },
            ..Default::default()
        },
        preset: PresetId::Balanced,
        hardware: HardwareFacts {
            ram_total_bytes: 32 << 30,
            ram_free_bytes: None,
            gpus: vec![],
        },
        origin: crate::host::LoadOrigin::Manual,
        port: 0,
        alias: "hidden-alias".into(),
        instance: "hidden-instance".into(),
        ready_ms: 0,
        generation: 1,
    };
    let props = json!({
        "default_generation_settings": {"n_ctx": 16384},
        "n_gpu_layers": 0, "n_threads": 8, "n_batch": 512, "flash_attn": true,
        "cache_type_k": "f16", "cache_type_v": "f16", "total_slots": 1, "cpu_moe": "off"
    });
    for devices in [None, Some(crate::hardware::Devices::Auto)] {
        let (report, issues) = metadata(root, &make(devices.clone()), &props, Some("AMD Example 123".into()), false);
        assert!(issues.is_empty(), "{devices:?}: {issues:?}");
        assert_eq!(report["settings"]["custom"], false, "{devices:?}");
    }
    for devices in [
        Some(crate::hardware::Devices::Cpu),
        Some(crate::hardware::Devices::Cards(vec![0])),
    ] {
        let (report, issues) = metadata(root, &make(devices.clone()), &props, Some("AMD Example 123".into()), false);
        assert_eq!(issues, vec!["custom"], "{devices:?}");
        assert_eq!(report["settings"]["custom"], true, "{devices:?}");
    }
}

fn content_store_instance_fixture(
    dir: &Path,
    library_id: &str,
    devices: &str,
) -> (crate::library::Library, crate::instances::Instance) {
    use crate::instances::{EngineRef, Instance, LaunchParams, ModelRef as InstanceModelRef};
    use sha2::Digest;
    let lib = crate::library::Library::new(dir.join("lib"));
    let bytes = b"GGUF";
    let sha = hex::encode(sha2::Sha256::digest(bytes));
    let build_dir = lib.build_dir(EngineId::LlamaCpp, "b100-cpu");
    std::fs::create_dir_all(&build_dir).unwrap();
    std::fs::write(build_dir.join("llama-server.exe"), b"fixture only").unwrap();
    std::fs::write(
        build_dir.join("engine.json"),
        json!({
            "engine": "llama_cpp",
            "version": "b100",
            "backend": "cpu",
            "commit": null,
            "mode": "hardlinked",
            "external_dir": null,
            "imported_from": null,
            "created_at": "2026-01-01T00:00:00.000Z"
        })
        .to_string(),
    )
    .unwrap();
    let cas = plinth_core::cas::Cas::open(lib.root().join("store")).unwrap();
    let blob = cas.blob_path(&sha).unwrap();
    std::fs::create_dir_all(blob.parent().unwrap()).unwrap();
    std::fs::write(&blob, bytes).unwrap();
    let mut index = plinth_core::cas::Index::default();
    index.blobs.insert(
        sha.clone(),
        plinth_core::cas::BlobEntry {
            size: bytes.len() as u64,
            storage: plinth_core::cas::Storage::Copy,
            added_unix: 0,
            manifests: Default::default(),
        },
    );
    index
        .save_atomic(&lib.root().join("store/index.json"))
        .unwrap();
    let def = Instance::new(
        "alpha",
        None,
        EngineRef::new(EngineId::LlamaCpp, "b100", Backend::Cpu, None),
        InstanceModelRef {
            sha256: Some(sha),
            library_id: library_id.into(),
            name: "demo-Q4_K_M.gguf".into(),
            size_bytes: bytes.len() as u64,
            shards: 1,
        },
        LaunchParams { devices: devices.into(), ..Default::default() },
    );
    (lib, def)
}

#[test]
fn content_store_public_model_identity_is_allowlisted_not_private() {
    let props = json!({
        "default_generation_settings": {"n_ctx": 16384},
        "n_gpu_layers": 0, "n_threads": 8, "n_batch": 512, "flash_attn": true,
        "cache_type_k": "f16", "cache_type_v": "f16", "total_slots": 1, "cpu_moe": "off"
    });
    let tmp = tempfile::tempdir().unwrap();
    let (lib, def) = content_store_instance_fixture(
        tmp.path(),
        "Qwen/Qwen3-8B-GGUF/main/demo-Q4_K_M.gguf",
        "auto",
    );
    let mut info = crate::manage::run_info_for_instance(&lib, &def, 12345).unwrap();
    assert!(
        !info.model_path.starts_with(lib.root().join("models")),
        "the content-store blob is the resolved launch identity: {}",
        info.model_path.display()
    );
    info.hardware = HardwareFacts {
        ram_total_bytes: 32 << 30,
        ram_free_bytes: None,
        gpus: vec![],
    };
    let (report, issues) = metadata(
        lib.root(),
        &info,
        &props,
        Some("AMD Example 123".into()),
        false,
    );
    assert_eq!(report["model"]["public_id"], "Qwen/Qwen3-8B-GGUF");
    assert_eq!(report["model"]["revision"], "main");
    assert_eq!(report["model"]["quantization"], "Q4_K_M");
    assert!(!issues.contains(&"private_model"), "{issues:?}");
    assert!(!issues.contains(&"missing_metadata"), "{issues:?}");
    assert!(issues.is_empty(), "{issues:?}");

    let private = tempfile::tempdir().unwrap();
    let (lib, def) = content_store_instance_fixture(
        private.path(),
        "local/private/main/demo-Q4_K_M.gguf",
        "auto",
    );
    let mut info = crate::manage::run_info_for_instance(&lib, &def, 12345).unwrap();
    info.hardware = HardwareFacts {
        ram_total_bytes: 32 << 30,
        ram_free_bytes: None,
        gpus: vec![],
    };
    let (report, issues) = metadata(
        lib.root(),
        &info,
        &props,
        Some("AMD Example 123".into()),
        false,
    );
    assert!(report["model"]["public_id"].is_null(), "{report}");
    assert!(issues.contains(&"private_model"), "{issues:?}");
    assert!(issues.contains(&"missing_metadata"), "{issues:?}");
}

#[test]
fn full_gpu_offload_sentinel_is_reported_as_all_not_99_layers() {
    let args = "-t 8 -ngl 99 -np 1 -b 512 -fa on --cache-type-k f16 --cache-type-v f16"
        .split_whitespace()
        .map(String::from)
        .collect::<Vec<_>>();
    assert_eq!(project_flags(&args)["n_gpu_layers"], json!("all"));
    let args = "-t 8 -ngl 32"
        .split_whitespace()
        .map(String::from)
        .collect::<Vec<_>>();
    assert_eq!(project_flags(&args)["n_gpu_layers"], json!(32));

    let root = Path::new("fixture");
    let run = RunInfo {
        engine: EngineId::LlamaCpp,
        build: BuildRef {
            engine: EngineId::LlamaCpp,
            version: "b1234".into(),
            backend: Backend::Cpu,
        },
        commit: None,
        model_name: "hidden-name".into(),
        model_path: root.join("models/Qwen/Qwen3-8B-GGUF/main/demo-Q4_K_M.gguf"),
        model_library_id: None,
        options: Default::default(),
        preset: PresetId::Balanced,
        hardware: HardwareFacts {
            ram_total_bytes: 32 << 30,
            ram_free_bytes: None,
            gpus: vec![],
        },
        origin: crate::host::LoadOrigin::Manual,
        port: 0,
        alias: "hidden-alias".into(),
        instance: "hidden-instance".into(),
        ready_ms: 0,
        generation: 1,
    };
    let props = json!({
        "default_generation_settings": {"n_ctx": 16384},
        "n_gpu_layers": "all", "n_threads": 8, "n_batch": 512, "flash_attn": true,
        "cache_type_k": "f16", "cache_type_v": "f16", "total_slots": 1, "cpu_moe": "off"
    });
    let (report, issues) = metadata(root, &run, &props, Some("AMD Example 123".into()), false);
    assert!(issues.is_empty(), "{issues:?}");
    assert_eq!(report["settings"]["gpu_layers"], json!("all"));
}

#[test]
fn missing_runtime_settings_are_not_comparable() {
    let root = Path::new("fixture");
    let run = RunInfo {
        engine: EngineId::LlamaCpp,
        build: BuildRef {
            engine: EngineId::LlamaCpp,
            version: "b1234".into(),
            backend: Backend::Cuda12,
        },
        commit: None,
        model_name: "hidden-name".into(),
        model_path: root.join("models/Qwen/Qwen3-8B-GGUF/main/demo-Q4_K_M.gguf"),
        model_library_id: None,
        options: Default::default(),
        preset: PresetId::Balanced,
        hardware: HardwareFacts {
            ram_total_bytes: 32 << 30,
            ram_free_bytes: None,
            gpus: vec![],
        },
        origin: crate::host::LoadOrigin::Manual,
        port: 0,
        alias: "hidden-alias".into(),
        instance: "hidden-instance".into(),
        ready_ms: 0,
        generation: 1,
    };
    // A /props answer with the context but none of the typed launch settings, and no projected
    // started spec: the report must keep unknown_settings and never mark the cases comparable.
    let props = json!({"default_generation_settings": {"n_ctx": 16384}});
    let (report, issues) = metadata(root, &run, &props, Some("AMD Example 123".into()), false);
    assert!(issues.contains(&"unknown_settings"), "{issues:?}");
    assert!(report["settings"]["parallel_slots"].is_null());
    assert_eq!(report["settings"]["flash_attention"], "unknown");
    let result = case(512, rounds(512), issues, false);
    assert_eq!(result["comparable"], false);
    assert!(result["issues"].as_array().unwrap().contains(&json!("unknown_settings")));
    // A complete synthetic report is descriptive only as well.
    let synthetic = case(512, rounds(512), vec![], true);
    assert_eq!(synthetic["comparable"], false);
}

#[test]
fn missing_or_unrecognized_cpu_metadata_is_rejected() {
    let root = Path::new("fixture");
    let run = RunInfo {
        engine: EngineId::LlamaCpp,
        build: BuildRef {
            engine: EngineId::LlamaCpp,
            version: "b1234".into(),
            backend: Backend::Cpu,
        },
        commit: None,
        model_name: "hidden-name".into(),
        model_path: root.join("models/Qwen/Qwen3-8B-GGUF/main/demo-Q4_K_M.gguf"),
        model_library_id: None,
        options: Default::default(),
        preset: PresetId::Balanced,
        hardware: HardwareFacts {
            ram_total_bytes: 32 << 30,
            ram_free_bytes: None,
            gpus: vec![],
        },
        origin: crate::host::LoadOrigin::Manual,
        port: 0,
        alias: "hidden-alias".into(),
        instance: "hidden-instance".into(),
        ready_ms: 0,
        generation: 1,
    };
    let props = json!({
        "default_generation_settings": {"n_ctx": 16384},
        "n_gpu_layers": 0, "n_threads": 8, "n_batch": 512, "flash_attn": true,
        "cache_type_k": "f16", "cache_type_v": "f16", "total_slots": 1, "cpu_moe": "off"
    });
    let (_, good) = metadata(root, &run, &props, Some("AMD Example 123".into()), false);
    assert!(good.is_empty(), "{good:?}");
    for cpu in [None, Some("unknown CPU".into())] {
        let (_, issues) = metadata(root, &run, &props, cpu, false);
        assert_eq!(issues, vec!["missing_metadata"], "{issues:?}");
        let result = case(512, rounds(512), issues, false);
        assert_eq!(result["status"], "complete");
        assert_eq!(result["comparable"], false);
        assert_eq!(result["issues"], json!(["missing_metadata"]));
    }
}

#[test]
fn synthetic_export() {
    let root = Path::new("fixture");
    let run = RunInfo {
        engine: EngineId::LlamaCpp,
        build: BuildRef {
            engine: EngineId::LlamaCpp,
            version: "b1234".into(),
            backend: Backend::Cuda12,
        },
        commit: None,
        model_name: "hidden-name".into(),
        model_path: root.join("models/Qwen/Qwen3-8B-GGUF/main/demo-Q4_K_M.gguf"),
        model_library_id: None,
        options: Default::default(),
        preset: PresetId::Balanced,
        hardware: HardwareFacts {
            ram_total_bytes: 32 << 30,
            ram_free_bytes: None,
            gpus: vec![
                GpuFacts {
                    name: "NVIDIA Example 123".into(),
                    vendor: GpuVendor::Nvidia,
                    vram_total_mib: 8192,
                    vram_free_mib: None,
                    compute_capability: None,
                    driver_version: None,
                    uuid: None,
                };
                2
            ],
        },
        origin: crate::host::LoadOrigin::Manual,
        port: 0,
        alias: "hidden-alias".into(),
        instance: "hidden-instance".into(),
        ready_ms: 0,
        generation: 1,
    };
    let props = json!({"default_generation_settings":{"n_ctx":16384},"n_gpu_layers":32,"n_threads":8,"n_batch":512,"flash_attn":true,"cache_type_k":"f16","total_slots":1,"cpu_moe":"off","log":"hidden-log"});
    let (mut report, issues) = metadata(root, &run, &props, Some("AMD Example 123".into()), true);
    assert!(issues.is_empty(), "{issues:?}");
    report["warmup"] = json!("ok");
    report["vram"] =
        json!({"scope":"all_devices_used_sum","peak_mib":11777,"interval_ms":1000,"samples":48});
    report["cases"] =
        json!(TARGETS.map(|t| case(t, rounds(t), vec![], report["synthetic"] == true)));
    assert_eq!(report["hardware"]["gpus"][0]["count"], 2);
    assert_eq!(report["synthetic"], true);
    for secret in [
        "hidden",
        "fixture",
        "never exported",
        "gguf",
        "alias",
        "log",
        "instance",
    ] {
        assert!(!report.to_string().contains(secret));
    }
    for path in [
        "fixture/models/local/me/imported/sk-key.gguf",
        "fixture/models/owner/private/main/key.gguf",
        "outside/user.gguf",
    ] {
        assert!(model(root, Path::new(path))["public_id"].is_null());
    }
    assert!(chip("NVIDIA GPU-serial").is_none());
    assert!(build("secret-key").is_none());
    if let Some(path) = std::env::var_os("PLINTH_SYNTHETIC_OUTPUT") {
        let file = std::fs::File::create_new(path).unwrap();
        serde_json::to_writer_pretty(file, &report).unwrap();
    }
}

#[derive(Default)]
struct LoopbackFacts {
    delay_ms: std::sync::atomic::AtomicU64,
    completed: std::sync::atomic::AtomicUsize,
}

async fn loopback_server(listener: tokio::net::TcpListener, facts: std::sync::Arc<LoopbackFacts>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    loop {
        let Ok((mut stream, _)) = listener.accept().await else { return };
        let facts = facts.clone();
        tokio::spawn(async move {
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            let mut header_end = None;
            while header_end.is_none() {
                let n = stream.read(&mut tmp).await.unwrap_or(0);
                if n == 0 { return; }
                buf.extend_from_slice(&tmp[..n]);
                header_end = buf.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4);
            }
            let header_end = header_end.unwrap();
            let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
            let first = head.lines().next().unwrap_or("");
            let mut parts = first.split_whitespace();
            let method = parts.next().unwrap_or("");
            let path = parts.next().unwrap_or("");
            let content_length = head
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length").then(|| value.trim().parse::<usize>().ok()).flatten()
                })
                .unwrap_or(0);
            while buf.len() < header_end + content_length {
                let n = stream.read(&mut tmp).await.unwrap_or(0);
                if n == 0 { break; }
                buf.extend_from_slice(&tmp[..n]);
            }
            let body = &buf[header_end..(header_end + content_length).min(buf.len())];
            let req: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
            let (content_type, payload) = match (method, path) {
                ("GET", "/props") => (
                    "application/json",
                    json!({
                        "default_generation_settings": {"n_ctx": 16384},
                        "n_gpu_layers": 0, "n_threads": 8, "n_batch": 512, "flash_attn": true,
                        "cache_type_k": "f16", "cache_type_v": "f16", "total_slots": 1, "cpu_moe": "off"
                    }).to_string(),
                ),
                ("POST", "/tokenize") => {
                    let content = req["content"].as_str().unwrap_or("");
                    let count = content.split_whitespace().count();
                    ("application/json", json!({"tokens": vec![1u8; count]}).to_string())
                }
                ("POST", "/v1/completions") => {
                    let delay = facts.delay_ms.load(std::sync::atomic::Ordering::SeqCst);
                    if delay > 0 {
                        tokio::time::sleep(Duration::from_millis(delay)).await;
                    }
                    let prompt = req["prompt"].as_str().unwrap_or("");
                    let prompt_tokens = prompt.split_whitespace().count();
                    let generated = req["max_tokens"].as_u64().unwrap_or(0);
                    facts.completed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let mut text = String::new();
                    text.push_str("data: {\"choices\":[{\"text\":\"w\"}]}\n\n");
                    text.push_str("data: {\"choices\":[{\"text\":\"w\"}]}\n\n");
                    text.push_str(&format!(
                        "data: {}\n\n",
                        json!({
                            "choices": [],
                            "usage": {"prompt_tokens": prompt_tokens, "completion_tokens": generated},
                            "timings": {
                                "prompt_per_second": 1000.0,
                                "predicted_per_second": 50.0,
                                "prompt_n": prompt_tokens,
                                "cache_n": 0
                            }
                        })
                    ));
                    text.push_str("data: [DONE]\n\n");
                    ("text/event-stream", text)
                }
                _ => ("application/json", json!({"error": "not found"}).to_string()),
            };
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                payload.len(),
                payload
            );
            let _ = stream.write_all(response.as_bytes()).await;
        });
    }
}

async fn loopback_rig() -> (tempfile::TempDir, std::sync::Arc<crate::manage::Inner>, std::sync::Arc<EngineHost>, std::sync::Arc<LoopbackFacts>, tokio::task::JoinHandle<()>) {
    use crate::gateway::{Gateway, GatewayConfig};
    use crate::manage::{AdapterFactory, HostManager};
    use crate::metrics::{GpuMode, MetricsConfig, MetricsService};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let facts = std::sync::Arc::new(LoopbackFacts::default());
    let server = tokio::spawn(loopback_server(listener, facts.clone()));
    let dir = tempfile::tempdir().unwrap();
    let lib = crate::library::Library::new(dir.path().join("lib"));
    let gw = Gateway::start(GatewayConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        security: Default::default(),
        local_token: None,
        ..Default::default()
    })
    .await
    .unwrap();
    let metrics = MetricsService::start(MetricsConfig {
        gpu: GpuMode::Off,
        probe_engine: false,
        ..Default::default()
    })
    .unwrap();
    let host = std::sync::Arc::new(EngineHost::with_metrics(lib.clone(), gw, metrics));
    let factory: AdapterFactory = std::sync::Arc::new(|_| Err(crate::error::Error::Unsupported("loopback fixture".into())));
    let manager = HostManager::attach(&host, factory);
    let root = host.library.root().to_path_buf();
    let run = RunInfo {
        engine: EngineId::LlamaCpp,
        build: BuildRef {
            engine: EngineId::LlamaCpp,
            version: "b1234".into(),
            backend: Backend::Cpu,
        },
        commit: None,
        model_name: "loopback-name-never-exported".into(),
        model_path: root.join("models/Qwen/Qwen3-8B-GGUF/main/demo-Q4_K_M.gguf"),
        model_library_id: None,
        options: crate::types::LaunchOptions { context: Some(16384), gpu_layers: Some(0), ..Default::default() },
        preset: PresetId::Balanced,
        hardware: HardwareFacts { ram_total_bytes: 32 << 30, ram_free_bytes: Some(24 << 30), gpus: vec![] },
        origin: crate::host::LoadOrigin::Manual,
        port,
        alias: "loopback-alias-never-exported".into(),
        instance: "loopback-instance-never-exported".into(),
        ready_ms: 0,
        generation: 1,
    };
    host.publish_running_for_test(run);
    let me = manager.inner.clone();
    me.set_cpu_label_for_test(Some("AMD Example 123".into()));
    (dir, me, host, facts, server)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn loopback_standard_run_is_complete_and_marks_cases_comparable() {
    let (_dir, me, host, facts, server) = loopback_rig().await;
    crate::bench::start(&me, true).await.unwrap();
    let status = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let v = me.bench.status();
            if v["running"] == false { break v; }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    server.abort();
    assert!(me.bench.cancel() == false, "the finished standard run releases the active slot");
    assert_eq!(host.running().unwrap().generation, 1, "the standard test never replaces the running model");
    let report = &status["standard"];
    if let Some(path) = std::env::var_os("PLINTH_LOOPBACK_REPORT") {
        let file = std::fs::File::create(path).unwrap();
        serde_json::to_writer_pretty(file, report).unwrap();
    }
    assert_eq!(report["protocol"], "plinth-bench/v1");
    assert_eq!(report["synthetic"], false);
    assert_eq!(report["warmup"], "ok");
    assert_eq!(report["model"]["public_id"], "Qwen/Qwen3-8B-GGUF");
    assert_eq!(report["model"]["revision"], "main");
    assert_eq!(report["model"]["quantization"], "Q4_K_M");
    assert_eq!(report["hardware"]["cpu"], "AMD Example 123");
    assert_eq!(report["engine"]["name"], "llama_cpp");
    assert_eq!(report["engine"]["build"], "b1234");
    assert_eq!(report["settings"]["parallel_slots"], 1);
    assert_eq!(report["settings"]["flash_attention"], "on");
    assert_eq!(report["settings"]["kv_type"], "f16");
    assert_eq!(report["vram"]["scope"], "unavailable");
    let cases = report["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 3);
    for (case, target) in cases.iter().zip([512u64, 2048, 8192]) {
        assert_eq!(case["target_prompt_tokens"], target);
        assert_eq!(case["status"], "complete", "{case}");
        assert_eq!(case["issues"], json!([]), "{case}");
        assert_eq!(case["comparable"], true, "{case}");
        assert_eq!(case["rounds"].as_array().unwrap().len(), 3, "{case}");
        for row in case["rounds"].as_array().unwrap() {
            assert_eq!(row["prompt_tokens"], target);
            assert_eq!(row["generated_tokens"], 256);
            assert_eq!(row["speed_source"], "engine");
            assert_eq!(row["issues"], json!([]));
        }
        assert_eq!(case["median"]["prefill_tps"], 1000.0);
        assert_eq!(case["median"]["decode_tps"], 50.0);
        assert!(case["median"]["ttft_ms"].as_f64().unwrap() > 0.0);
    }
    assert_eq!(facts.completed.load(std::sync::atomic::Ordering::SeqCst), 10, "warm-up plus 3 x 3 measured rounds");
    let text = report.to_string();
    for private in ["loopback-name-never-exported", "loopback-alias-never-exported", "loopback-instance-never-exported", "demo-Q4_K_M.gguf", "hidden"] {
        assert!(!text.contains(private), "report leaked {private}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn loopback_without_cpu_metadata_stays_complete_and_not_comparable() {
    let (_dir, me, host, facts, server) = loopback_rig().await;
    me.set_cpu_label_for_test(None);
    crate::bench::start(&me, true).await.unwrap();
    let status = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let v = me.bench.status();
            if v["running"] == false { break v; }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    server.abort();
    assert_eq!(host.running().unwrap().generation, 1);
    let report = &status["standard"];
    assert_eq!(report["warmup"], "ok");
    assert_eq!(report["synthetic"], false);
    assert!(report["hardware"]["cpu"].is_null());
    let cases = report["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 3);
    for case in cases {
        assert_eq!(case["status"], "complete", "{case}");
        assert_eq!(case["issues"], json!(["missing_metadata"]), "{case}");
        assert_eq!(case["comparable"], false, "{case}");
        for row in case["rounds"].as_array().unwrap() {
            assert_eq!(row["speed_source"], "engine");
            assert_eq!(row["issues"], json!([]));
        }
    }
    assert_eq!(facts.completed.load(std::sync::atomic::Ordering::SeqCst), 10);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn loopback_standard_cancel_clears_active_and_never_marks_comparable() {
    let (_dir, me, host, facts, server) = loopback_rig().await;
    facts.delay_ms.store(250, std::sync::atomic::Ordering::SeqCst);
    crate::bench::start(&me, true).await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(me.bench.cancel(), "the running standard test can be cancelled");
    let status = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let v = me.bench.status();
            if v["running"] == false { break v; }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    server.abort();
    assert!(!me.bench.cancel(), "cancel after completion reports no active test");
    assert_eq!(host.running().unwrap().generation, 1);
    let report = &status["standard"];
    assert_eq!(report["cases"].as_array().unwrap().len(), 3);
    for case in report["cases"].as_array().unwrap() {
        assert_eq!(case["comparable"], false, "{case}");
        let dump = case.to_string();
        assert!(dump.contains("cancelled") || dump.contains("request_failed"), "{case}");
    }
}
