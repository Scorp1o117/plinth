//! Post-start notice for the running page: a CUDA llama.cpp build that reports no CUDA device.
//!
//! It reads only what already exists when a start becomes ready: the installed build and its remembered
//! `--list-devices` answer, plus the launch options. It never runs anything, changes a build or installs.

use std::path::Path;

use plinth_core::msg::Coded;
use plinth_engines::{
    llama_cpp::{builds, gpu_warning::cpu_fallback_warning},
    BuildRef, EngineId, LaunchOptions, Library,
};

/// The warning for a running launch, or `None` when nothing reliable or surprising is known. Other engines,
/// an explicit CPU choice, a remembered list with a CUDA device, an unknown list, and non-CUDA builds all
/// return `None`.
pub(super) fn for_running(
    library_root: &Path,
    engine: EngineId,
    build: Option<&BuildRef>,
    options: &LaunchOptions,
) -> Option<Coded> {
    if engine != EngineId::LlamaCpp {
        return None;
    }
    let build = build?;
    let installed = builds::installed(&Library::new(library_root)).into_iter().find(|b| b.build == *build)?;
    cpu_fallback_warning(&installed, options)
}

#[cfg(test)]
mod tests {
    use super::*;
    use plinth_engines::{Backend, FoundBuild, InstallMode, NoProgress};
    use std::collections::BTreeMap;

    fn fixture() -> (tempfile::TempDir, std::path::PathBuf, BuildRef, std::path::PathBuf) {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("b13132-cuda13.5");
        std::fs::create_dir_all(&src).unwrap();
        let exe_name = builds::server_exe_name();
        std::fs::write(src.join(&exe_name), b"exe").unwrap();
        std::fs::write(src.join("ggml-cuda.dll"), b"MZ\x00cublas64_13.dll\x00cudart64_13.dll\x00cublasLt64_13.dll\x00").unwrap();
        let found = FoundBuild {
            engine: EngineId::LlamaCpp,
            version: "b13132".into(),
            backend: Backend::Cuda13,
            root: src.clone(),
            server_exe: src.join(exe_name),
            commit: None,
            origin: "test".into(),
            size_bytes: 3,
            components: BTreeMap::new(),
            recognition: None,
            missing: Vec::new(),
        };
        let lib = t.path().join("lib");
        let installed = builds::import(&Library::new(&lib), &found, &NoProgress).unwrap();
        (t, lib, installed.build, installed.root)
    }

    fn remember_devices(root: &Path, exe: &Path, devices: &[(&str, &str)]) {
        let meta = std::fs::metadata(exe).unwrap();
        let modified_ns = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos().min(u128::from(u64::MAX)) as u64);
        let name: String = exe.file_name().unwrap().to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' }).collect();
        let answer = serde_json::json!({
            "exe": exe,
            "bytes": meta.len(),
            "modified_ns": modified_ns,
            "devices": devices.iter().map(|(id, name)| serde_json::json!({ "id": id, "name": name })).collect::<Vec<_>>(),
        });
        std::fs::write(root.join(format!("plinth-devices-{name}.json")), answer.to_string()).unwrap();
    }

    #[test]
    fn running_page_warns_only_for_a_cuda_build_with_no_listed_device_and_stays_silent_for_cpu() {
        // No remembered list yet: nothing is claimed.
        let (_t, lib, build, root) = fixture();
        let exe = plinth_engines::llama_cpp::builds::installed(&Library::new(&lib))[0].server_exe.clone();
        assert!(for_running(&lib, EngineId::LlamaCpp, Some(&build), &LaunchOptions::default()).is_none());

        // Known empty list warns for a CUDA build that did not choose CPU.
        let (_t2, lib2, build2, root2) = fixture();
        let exe2 = plinth_engines::llama_cpp::builds::installed(&Library::new(&lib2))[0].server_exe.clone();
        remember_devices(&root2, &exe2, &[]);
        let warning = for_running(&lib2, EngineId::LlamaCpp, Some(&build2), &LaunchOptions::default())
            .expect("known empty device list warns for a CUDA build that did not choose CPU");
        assert_eq!(warning.code, plinth_core::msg::Code::EngineCudaCpuFallback);
        assert!(warning.english().contains(plinth_engines::llama_cpp::gpu_warning::cuda_runtime_files(13)[0]), "{}", warning.english());
        let _ = (&root, &exe);

        // A listed CUDA device is silent, and so is an explicit CPU choice.
        let (_t3, lib3, build3, root3) = fixture();
        let exe3 = plinth_engines::llama_cpp::builds::installed(&Library::new(&lib3))[0].server_exe.clone();
        remember_devices(&root3, &exe3, &[("CUDA0", "NVIDIA GeForce RTX 5070 Ti")]);
        assert!(for_running(&lib3, EngineId::LlamaCpp, Some(&build3), &LaunchOptions::default()).is_none());
        let cpu = LaunchOptions { force_cpu: true, ..Default::default() };
        let zero = LaunchOptions { gpu_layers: Some(0), ..Default::default() };
        let (_t4, lib4, build4, root4) = fixture();
        let exe4 = plinth_engines::llama_cpp::builds::installed(&Library::new(&lib4))[0].server_exe.clone();
        remember_devices(&root4, &exe4, &[]);
        assert!(for_running(&lib4, EngineId::LlamaCpp, Some(&build4), &cpu).is_none());
        assert!(for_running(&lib4, EngineId::LlamaCpp, Some(&build4), &zero).is_none());
        // Another engine's build and a Vulkan record never receive the CUDA notice.
        let vulkan = BuildRef { engine: EngineId::LlamaCpp, version: "b13132".into(), backend: Backend::Vulkan };
        assert!(for_running(&lib4, EngineId::LlamaCpp, Some(&vulkan), &LaunchOptions::default()).is_none());
        assert!(for_running(&lib4, EngineId::Strata, Some(&build4), &LaunchOptions::default()).is_none());
        let _ = InstallMode::Hardlinked;
    }
}
