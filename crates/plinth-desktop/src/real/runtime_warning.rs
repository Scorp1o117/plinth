//! Post-start notice for the running page: a CUDA llama.cpp build that loaded no layers on the GPU.
//!
//! It reads only what already exists when a start becomes ready: the installed build, the launch options and
//! argv actually used, and the engine's own startup log. It never runs anything, changes a build or installs.

use std::path::Path;

use plinth_core::msg::Coded;
use plinth_engines::{
    llama_cpp::{builds, gpu_warning::cpu_fallback_warning},
    BuildRef, EngineId, LaunchOptions, Library,
};

/// The warning for a start that just became ready, or `None` when nothing reliable or surprising is known.
/// Other engines, an explicit CPU choice, partial/full offload, non-CUDA builds and logs without offload
/// evidence all return `None`.
pub(super) fn for_running(
    library_root: &Path,
    engine: EngineId,
    build: Option<&BuildRef>,
    options: &LaunchOptions,
    args: &[String],
    run_dir: Option<&Path>,
) -> Option<Coded> {
    if engine != EngineId::LlamaCpp {
        return None;
    }
    let build = build?;
    let run_dir = run_dir?;
    let log = plinth_engines::supervisor::startup_lines(run_dir).join("\n");
    let installed = builds::installed(&Library::new(library_root)).into_iter().find(|b| b.build == *build)?;
    let saved_args;
    let args = if args.is_empty() {
        saved_args = std::fs::read(run_dir.join("launch.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<plinth_engines::LaunchSpec>(&b).ok())
            .map(|s| s.args)
            .unwrap_or_default();
        saved_args.as_slice()
    } else {
        args
    };
    cpu_fallback_warning(&installed, options, args, &log)
}

#[cfg(test)]
mod tests {
    use super::*;
    use plinth_engines::{Backend, FoundBuild, InstallMode, NoProgress};
    use std::collections::BTreeMap;

    fn fixture() -> (tempfile::TempDir, std::path::PathBuf, BuildRef) {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("b13132-cuda13.5");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("llama-server.exe"), b"exe").unwrap();
        std::fs::write(src.join("ggml-cuda.dll"), b"MZ\x00cublas64_13.dll\x00cudart64_13.dll\x00cublasLt64_13.dll\x00").unwrap();
        let found = FoundBuild {
            engine: EngineId::LlamaCpp,
            version: "b13132".into(),
            backend: Backend::Cuda13,
            root: src.clone(),
            server_exe: src.join("llama-server.exe"),
            commit: None,
            origin: "test".into(),
            size_bytes: 3,
            components: BTreeMap::new(),
            recognition: None,
            missing: Vec::new(),
        };
        let lib = t.path().join("lib");
        let installed = builds::import(&Library::new(&lib), &found, &NoProgress).unwrap();
        (t, lib, installed.build)
    }

    #[test]
    fn running_page_warns_only_for_a_cuda_start_that_fell_back_and_stays_silent_for_cpu() {
        let (_t, lib, build) = fixture();
        let run = tempfile::tempdir().unwrap();
        std::fs::write(run.path().join("stderr.log"), "load_tensors: offloaded 0/32 layers to GPU\n").unwrap();
        let args = vec!["-ngl".to_string(), "99".to_string()];
        let warning = for_running(&lib, EngineId::LlamaCpp, Some(&build), &LaunchOptions::default(), &args, Some(run.path()))
            .expect("CUDA build with zero offloaded layers is a fallback");
        assert_eq!(warning.code, plinth_core::msg::Code::EngineCudaCpuFallback);
        assert!(warning.english().contains("cudart64_13.dll"), "{}", warning.english());

        std::fs::write(run.path().join("stderr.log"), "load_tensors: offloaded 16/32 layers to GPU\n").unwrap();
        assert!(for_running(&lib, EngineId::LlamaCpp, Some(&build), &LaunchOptions::default(), &args, Some(run.path())).is_none());
        std::fs::write(run.path().join("stderr.log"), "load_tensors: offloaded 0/32 layers to GPU\n").unwrap();
        let cpu = LaunchOptions { force_cpu: true, ..Default::default() };
        assert!(for_running(&lib, EngineId::LlamaCpp, Some(&build), &cpu, &args, Some(run.path())).is_none());
        let vulkan = BuildRef { engine: EngineId::LlamaCpp, version: "b13132".into(), backend: Backend::Vulkan };
        assert!(for_running(&lib, EngineId::LlamaCpp, Some(&vulkan), &LaunchOptions::default(), &args, Some(run.path())).is_none());
        assert!(for_running(&lib, EngineId::Strata, Some(&build), &LaunchOptions::default(), &args, Some(run.path())).is_none());
        assert!(for_running(&lib, EngineId::LlamaCpp, Some(&build), &LaunchOptions::default(), &args, Some(&run.path().join("missing"))).is_none());
        let _ = InstallMode::Hardlinked;
    }
}
