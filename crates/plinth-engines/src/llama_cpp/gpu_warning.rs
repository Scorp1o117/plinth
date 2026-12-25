//! Advisory warnings for a CUDA llama.cpp build that cannot use the graphics card.
//!
//! These notices never block a start, switch a build or install anything. They only read the build's own
//! files, its cached or freshly asked `--list-devices` answer and the startup log.

use plinth_core::msg::{Code, Coded};

use super::builds;
use crate::devices::{self, BackendDevice};
use crate::hardware::Devices;
use crate::types::{Backend, InstalledBuild, LaunchOptions};

/// The CUDA runtime libraries llama.cpp loads for one CUDA major version on this platform.
pub fn cuda_runtime_files(major: u32) -> &'static [&'static str] {
    const WINDOWS_13: &[&str] = &["cudart64_13.dll", "cublas64_13.dll", "cublasLt64_13.dll"];
    const WINDOWS_12: &[&str] = &["cudart64_12.dll", "cublas64_12.dll", "cublasLt64_12.dll"];
    const UNIX_13: &[&str] = &["libcudart.so.13", "libcublas.so.13", "libcublasLt.so.13"];
    const UNIX_12: &[&str] = &["libcudart.so.12", "libcublas.so.12", "libcublasLt.so.12"];
    if cfg!(windows) {
        match major {
            13 => WINDOWS_13,
            12 => WINDOWS_12,
            _ => &[],
        }
    } else {
        match major {
            13 => UNIX_13,
            12 => UNIX_12,
            _ => &[],
        }
    }
}

fn cuda_major(backend: Backend) -> Option<u32> {
    match backend {
        Backend::Cuda13 => Some(13),
        Backend::Cuda12 => Some(12),
        _ => None,
    }
}

/// The CUDA backend a build really needs: the files on disk win over an older `engine.json` record that
/// may have been written with the wrong major version, while a CUDA record is kept when no file evidence
/// is readable. Never edits the record.
pub fn effective_cuda_backend(build: &InstalledBuild) -> Option<Backend> {
    for dir in [&build.bin_dir, &build.root] {
        if let Some(major) = builds::cuda_major_from_dir(dir) {
            return Some(if major == 13 { Backend::Cuda13 } else { Backend::Cuda12 });
        }
    }
    build.build.backend.is_cuda().then_some(build.build.backend)
}

/// The runtime library names to show in a warning: the ones not beside the executable when any are absent,
/// otherwise the full expected list for that CUDA version.
fn runtime_files_text(build: &InstalledBuild, major: u32) -> String {
    let expected = cuda_runtime_files(major);
    let missing = crate::engine_build::missing_runtime_dlls(build, expected);
    let names: Vec<String> = if missing.is_empty() {
        expected.iter().map(|n| (*n).to_string()).collect()
    } else {
        missing
    };
    if names.is_empty() {
        "CUDA runtime libraries".into()
    } else {
        names.join(", ")
    }
}

fn no_device_warning_for(build: &InstalledBuild, backend: Backend, listed: &[BackendDevice]) -> Option<Coded> {
    let major = cuda_major(backend)?;
    if listed.iter().any(|d| d.id.to_ascii_uppercase().starts_with("CUDA")) {
        return None;
    }
    Some(
        Coded::new(Code::EngineCudaNoDevice)
            .with("version", build.build.version.clone())
            .with("cuda", major.to_string())
            .with("files", runtime_files_text(build, major)),
    )
}

/// The warning for a CUDA build whose `--list-devices` output names no CUDA device. Pure; takes the probe
/// output so tests can use synthetic text without starting an engine.
pub fn no_device_warning_from_output(build: &InstalledBuild, devices_text: &str) -> Option<Coded> {
    let backend = effective_cuda_backend(build)?;
    let listed = devices::parse_list_devices(devices_text);
    no_device_warning_for(build, backend, &listed)
}

/// The warning for a CUDA build whose device list is already known (a cached `--list-devices` answer from a
/// start or import) and names no CUDA device. Read-only: never runs the build.
pub fn known_no_device_warning(build: &InstalledBuild) -> Option<Coded> {
    let backend = effective_cuda_backend(build)?;
    let listed = devices::known_devices_in(&build.root, &build.server_exe)?;
    no_device_warning_for(build, backend, &listed)
}

/// The warning for a CUDA build, asking its own `--list-devices` when `probe` is true and no answer is known
/// yet. Used at import/enable; scan and engine listings call [`known_no_device_warning`] instead.
pub fn build_no_device_warning(build: &InstalledBuild, probe: bool) -> Option<Coded> {
    let backend = effective_cuda_backend(build)?;
    let listed = match devices::known_devices_in(&build.root, &build.server_exe) {
        Some(list) => list,
        None if probe => devices::list_devices_in(&build.root, &build.server_exe).ok()?,
        None => return None,
    };
    no_device_warning_for(build, backend, &listed)
}

fn arg_value<'a>(args: &'a [String], names: &[&str]) -> Option<&'a str> {
    let mut found = None;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if names.contains(&arg) {
            if let Some(value) = args.get(i + 1) {
                found = Some(value.as_str());
            }
            i += 2;
            continue;
        }
        for name in names {
            if let Some(value) = arg.strip_prefix(&format!("{name}=")) {
                found = Some(value);
            }
        }
        i += 1;
    }
    found
}

/// Whether the person asked for the processor on purpose, in which case a CPU run is never warned about.
fn cpu_chosen(options: &LaunchOptions, args: &[String]) -> bool {
    if options.force_cpu || options.tuning.devices.as_ref().is_some_and(Devices::is_cpu) {
        return true;
    }
    if arg_value(args, &["-ngl", "--n-gpu-layers", "--gpu-layers"]).is_some_and(|v| v.trim() == "0") {
        return true;
    }
    arg_value(args, &["--device", "-dev"]).is_some_and(|v| v.trim().eq_ignore_ascii_case("none"))
}

fn leading_u32(text: &str) -> Option<u32> {
    let digits: String = text.trim_start().chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// Whether the engine's startup log shows that no layer went to the GPU, or that CUDA failed to initialize.
fn ran_without_gpu(log_text: &str) -> bool {
    for line in log_text.lines() {
        let low = line.to_ascii_lowercase();
        if let Some(at) = low.find("offloaded ") {
            let rest = &rest_after(&low, at + "offloaded ".len());
            if leading_u32(rest) == Some(0) && rest.contains("layers") {
                return true;
            }
        }
        if let Some(at) = low.find("offloading ") {
            let rest = &rest_after(&low, at + "offloading ".len());
            if leading_u32(rest) == Some(0) && rest.contains("repeating") {
                return true;
            }
        }
        for marker in [
            "ggml_cuda_init: failed",
            "failed to initialize cuda",
            "cuda initialization failed",
            "failed to load cuda backend",
            "could not initialize cuda",
            "could not load cuda backend",
            "no cuda-capable device",
            "found 0 cuda devices",
        ] {
            if low.contains(marker) {
                return true;
            }
        }
    }
    false
}

fn rest_after<'a>(s: &'a str, at: usize) -> &'a str {
    s.get(at..).unwrap_or("")
}

/// The warning after a start where CUDA was requested but the model loaded no layers on the GPU and ran on
/// the CPU. Silent for non-CUDA builds, an explicit CPU choice, a real offload (full or partial), or a log
/// with no reliable evidence.
pub fn cpu_fallback_warning(build: &InstalledBuild, options: &LaunchOptions, args: &[String], log_text: &str) -> Option<Coded> {
    let backend = effective_cuda_backend(build)?;
    let major = cuda_major(backend)?;
    if cpu_chosen(options, args) || !ran_without_gpu(log_text) {
        return None;
    }
    Some(
        Coded::new(Code::EngineCudaCpuFallback)
            .with("version", build.build.version.clone())
            .with("cuda", major.to_string())
            .with("files", runtime_files_text(build, major)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{BuildRef, EngineId, InstallMode};
    use std::collections::BTreeMap;
    use std::path::Path;

    fn write(path: &Path, bytes: &[u8]) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, bytes).unwrap();
    }

    fn build(dir: &Path, backend: Backend) -> InstalledBuild {
        InstalledBuild {
            build: BuildRef { engine: EngineId::LlamaCpp, version: "b13132".into(), backend },
            root: dir.to_path_buf(),
            bin_dir: dir.to_path_buf(),
            server_exe: dir.join("llama-server.exe"),
            mode: InstallMode::Hardlinked,
            commit: None,
            components: BTreeMap::new(),
        }
    }

    #[test]
    fn a_cuda_build_with_no_listed_device_warns_and_a_present_device_is_silent() {
        let t = tempfile::tempdir().unwrap();
        let b = build(t.path(), Backend::Cuda13);
        write(&t.path().join("ggml-cuda.dll"), b"MZ\x00cublas64_13.dll\x00cudart64_13.dll\x00");
        // Synthetic --list-devices output: an explicit empty list against a listed CUDA device.
        let empty = "ggml_cuda_init: found 0 CUDA devices\nAvailable devices:\n";
        let present = "ggml_cuda_init: found 1 CUDA devices\nAvailable devices:\n  CUDA0: NVIDIA GeForce RTX 5070 Ti (16275 MiB, 15037 MiB free)\n";
        let w = no_device_warning_from_output(&b, empty).expect("a CUDA build with no CUDA device warns");
        assert_eq!(w.code, Code::EngineCudaNoDevice);
        let en = w.english();
        assert!(en.contains("cudart64_13.dll") && en.contains("CUDA 13") && en.contains("cudart archive"), "{en}");
        assert!(no_device_warning_from_output(&b, present).is_none());

        // An old record that says CUDA 12 still shows the CUDA 13 runtime files the binary needs.
        let old = build(t.path(), Backend::Cuda12);
        let w = no_device_warning_from_output(&old, empty).expect("a CUDA record still warns");
        assert_eq!(w.params["cuda"], "13");
        assert!(w.english().contains("cudart64_13.dll"), "{}", w.english());

        // A Vulkan or CPU build is not warned about as a CUDA fallback.
        let plain = tempfile::tempdir().unwrap();
        assert!(no_device_warning_from_output(&build(plain.path(), Backend::Vulkan), empty).is_none());
        assert!(no_device_warning_from_output(&build(plain.path(), Backend::Cpu), empty).is_none());
    }

    #[test]
    fn cpu_fallback_warns_only_when_gpu_use_was_asked_for_and_not_chosen_as_cpu() {
        let t = tempfile::tempdir().unwrap();
        let b = build(t.path(), Backend::Cuda13);
        write(&t.path().join("ggml-cuda.dll"), b"MZ\x00cublas64_13.dll\x00cudart64_13.dll\x00");
        let opts = LaunchOptions::default();
        let args = vec!["-ngl".to_string(), "99".to_string()];
        let log0 = "load_tensors: offloaded 0/32 layers to GPU\n";
        let w = cpu_fallback_warning(&b, &opts, &args, log0).expect("GPU requested but 0 layers loaded warns");
        assert_eq!(w.code, Code::EngineCudaCpuFallback);
        assert!(w.english().contains("cudart64_13.dll") && w.english().contains("running on the CPU"), "{}", w.english());

        // Partial or full offload is use of the GPU, and an explicit CPU choice must stay silent.
        assert!(cpu_fallback_warning(&b, &opts, &args, "load_tensors: offloaded 16/32 layers to GPU\n").is_none());
        assert!(cpu_fallback_warning(&b, &opts, &args, "load_tensors: offloaded 32/32 layers to GPU\n").is_none());
        let force_cpu = LaunchOptions { force_cpu: true, ..Default::default() };
        assert!(cpu_fallback_warning(&b, &force_cpu, &args, log0).is_none());
        let cpu_devices = LaunchOptions { tuning: crate::types::Tuning { devices: Some(Devices::Cpu), ..Default::default() }, ..Default::default() };
        assert!(cpu_fallback_warning(&b, &cpu_devices, &args, log0).is_none());
        let cpu_args = vec!["-ngl".to_string(), "0".to_string()];
        assert!(cpu_fallback_warning(&b, &opts, &cpu_args, log0).is_none());
        let dev_none = vec!["--device".to_string(), "none".to_string()];
        assert!(cpu_fallback_warning(&b, &opts, &dev_none, log0).is_none());
        // A non-CUDA build and a log with no placement evidence are silent too.
        let plain = tempfile::tempdir().unwrap();
        assert!(cpu_fallback_warning(&build(plain.path(), Backend::Vulkan), &opts, &args, log0).is_none());
        assert!(cpu_fallback_warning(&b, &opts, &args, "nothing about placement\n").is_none());
        // A CUDA initialization failure line is enough without an offload count.
        assert!(cpu_fallback_warning(&b, &opts, &args, "ggml_cuda_init: failed to initialize CUDA\n").is_some());
    }
}
