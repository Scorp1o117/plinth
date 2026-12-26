//! Advisory warnings for a CUDA llama.cpp build that cannot use the graphics card.
//!
//! These notices never block a start, switch a build or install anything. They only read the build's own
//! files and its remembered `--list-devices` answer.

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

fn warning_for_no_device(build: &InstalledBuild, backend: Backend, listed: &[BackendDevice], after_start: bool) -> Option<Coded> {
    let major = cuda_major(backend)?;
    if devices::list_has_backend_device(listed, backend) {
        return None;
    }
    let missing = crate::engine_build::missing_runtime_dlls(build, cuda_runtime_files(major));
    if missing.is_empty() {
        return Some(
            Coded::new(Code::EngineCudaNoDeviceRuntimePresent)
                .with("version", build.build.version.clone())
                .with("cuda", major.to_string()),
        );
    }
    let code = if after_start { Code::EngineCudaCpuFallback } else { Code::EngineCudaNoDevice };
    Some(
        Coded::new(code)
            .with("version", build.build.version.clone())
            .with("cuda", major.to_string())
            .with("files", missing.join(", ")),
    )
}

/// The warning for a CUDA build whose `--list-devices` output names no CUDA device. Pure; takes the probe
/// output so tests can use synthetic text without starting an engine.
pub fn no_device_warning_from_output(build: &InstalledBuild, devices_text: &str) -> Option<Coded> {
    let backend = effective_cuda_backend(build)?;
    let listed = devices::parse_list_devices(devices_text);
    warning_for_no_device(build, backend, &listed, false)
}

/// The warning for a CUDA build whose device list is already known (a cached `--list-devices` answer from a
/// start or import) and names no CUDA device. Read-only: never runs the build.
pub fn known_no_device_warning(build: &InstalledBuild) -> Option<Coded> {
    let backend = effective_cuda_backend(build)?;
    let listed = devices::known_devices_in(&build.root, &build.server_exe)?;
    warning_for_no_device(build, backend, &listed, false)
}

/// The warning for a CUDA build, asking its own `--list-devices` when `probe` is true and the remembered
/// answer is missing or names no device for this backend (an import asks again after runtime files were
/// added). Scan and engine listings call [`known_no_device_warning`] instead and run nothing.
pub fn build_no_device_warning(build: &InstalledBuild, probe: bool) -> Option<Coded> {
    let backend = effective_cuda_backend(build)?;
    let listed = match devices::known_devices_in(&build.root, &build.server_exe) {
        Some(list) if !probe || devices::list_has_backend_device(&list, backend) => list,
        _ if probe => devices::list_devices_in(backend, &build.root, &build.server_exe).ok()?,
        Some(list) => list,
        None => return None,
    };
    warning_for_no_device(build, backend, &listed, false)
}

/// Whether the person asked for the processor on purpose, so the fallback notice stays silent. This is for the
/// notice only; it does not decide whether a start probes or plans a device. Reads `force_cpu`, `Devices::Cpu`, the
/// effective `-ngl`/`--gpu-layers`/`--n-gpu-layers` value (extra arguments win over `gpu_layers`) and `--device none`.
pub fn cpu_chosen(options: &LaunchOptions) -> bool {
    if options.force_cpu || options.tuning.devices.as_ref().is_some_and(Devices::is_cpu) {
        return true;
    }
    let user = super::extra::parse(&options.extra_args);
    let zero_layers = match user.gpu_layers {
        Some(super::extra::Layers::N(0)) => true,
        Some(_) => false,
        None => options.gpu_layers == Some(0),
    };
    if zero_layers {
        return true;
    }
    user.device.as_deref().is_some_and(|v| v.trim().eq_ignore_ascii_case("none"))
}

/// The warning after a start where CUDA was requested but the build's remembered device list names no CUDA
/// device and the person did not choose the CPU. Silent for non-CUDA builds, an explicit CPU choice, a
/// device list with a CUDA device, or an unknown device list.
pub fn cpu_fallback_warning(build: &InstalledBuild, options: &LaunchOptions) -> Option<Coded> {
    if cpu_chosen(options) {
        return None;
    }
    let backend = effective_cuda_backend(build)?;
    let listed = devices::known_devices_in(&build.root, &build.server_exe)?;
    warning_for_no_device(build, backend, &listed, true)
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
            server_exe: dir.join(builds::server_exe_name()),
            mode: InstallMode::Hardlinked,
            commit: None,
            components: BTreeMap::new(),
        }
    }

    fn runtime_files(dir: &Path, major: u32) {
        for name in cuda_runtime_files(major) {
            write(&dir.join(name), b"dll");
        }
    }

    fn cuda_device() -> BackendDevice {
        BackendDevice { id: "CUDA0".into(), name: "NVIDIA GeForce RTX 5070 Ti".into() }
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
        let first = cuda_runtime_files(13)[0];
        assert!(en.contains(first) && en.contains("CUDA 13") && en.contains("cudart archive"), "{en}");
        assert!(no_device_warning_from_output(&b, present).is_none());

        // An old record that says CUDA 12 still shows the CUDA 13 runtime files the binary needs.
        let old = build(t.path(), Backend::Cuda12);
        let w = no_device_warning_from_output(&old, empty).expect("a CUDA record still warns");
        assert_eq!(w.params["cuda"], "13");
        assert!(w.english().contains(first), "{}", w.english());

        // A Vulkan or CPU build is not warned about as a CUDA fallback.
        let plain = tempfile::tempdir().unwrap();
        assert!(no_device_warning_from_output(&build(plain.path(), Backend::Vulkan), empty).is_none());
        assert!(no_device_warning_from_output(&build(plain.path(), Backend::Cpu), empty).is_none());
    }

    #[test]
    fn all_runtime_files_present_says_to_check_the_driver_instead_of_blaming_files() {
        let t = tempfile::tempdir().unwrap();
        let b = build(t.path(), Backend::Cuda13);
        write(&t.path().join("ggml-cuda.dll"), b"MZ\x00cublas64_13.dll\x00cudart64_13.dll\x00");
        runtime_files(t.path(), 13);
        let empty = "Available devices:\n";
        let w = no_device_warning_from_output(&b, empty).expect("no device still warns");
        assert_eq!(w.code, Code::EngineCudaNoDeviceRuntimePresent);
        let en = w.english();
        assert!(en.contains("runtime files are present") && en.contains("NVIDIA driver"), "{en}");
        assert!(!en.contains("probably missing"), "no missing-file blame: {en}");

        // The after-start notice uses the same present-files wording when the remembered list is empty.
        write(&b.server_exe, b"exe");
        devices::remember_devices_answer(t.path(), &b.server_exe, Vec::new());
        let w = cpu_fallback_warning(&b, &LaunchOptions::default()).expect("no device at start warns");
        assert_eq!(w.code, Code::EngineCudaNoDeviceRuntimePresent);
        assert!(w.english().contains("NVIDIA driver"), "{}", w.english());
    }

    #[test]
    fn cpu_fallback_warns_only_when_gpu_use_was_asked_for_and_not_chosen_as_cpu() {
        let t = tempfile::tempdir().unwrap();
        let b = build(t.path(), Backend::Cuda13);
        write(&t.path().join("ggml-cuda.dll"), b"MZ\x00cublas64_13.dll\x00cudart64_13.dll\x00");
        write(&b.server_exe, b"exe");
        devices::remember_devices_answer(t.path(), &b.server_exe, Vec::new());
        let opts = LaunchOptions::default();
        let first = cuda_runtime_files(13)[0];
        let w = cpu_fallback_warning(&b, &opts).expect("known empty CUDA device list warns after a GPU start");
        assert_eq!(w.code, Code::EngineCudaCpuFallback);
        assert!(w.english().contains(first) && w.english().contains("running on the CPU"), "{}", w.english());

        // A listed CUDA device is silent, and so is an unknown device list.
        devices::remember_devices_answer(t.path(), &b.server_exe, vec![cuda_device()]);
        assert!(cpu_fallback_warning(&b, &opts).is_none());
        let unknown = tempfile::tempdir().unwrap();
        let u = build(unknown.path(), Backend::Cuda13);
        write(&unknown.path().join("ggml-cuda.dll"), b"MZ\x00cublas64_13.dll\x00cudart64_13.dll\x00");
        assert!(cpu_fallback_warning(&u, &opts).is_none());

        // Explicit CPU choices stay silent: force_cpu, Devices::Cpu, gpu_layers = 0, and extra arguments.
        devices::remember_devices_answer(t.path(), &b.server_exe, Vec::new());
        let force_cpu = LaunchOptions { force_cpu: true, ..Default::default() };
        assert!(cpu_fallback_warning(&b, &force_cpu).is_none());
        let cpu_devices = LaunchOptions { tuning: crate::types::Tuning { devices: Some(Devices::Cpu), ..Default::default() }, ..Default::default() };
        assert!(cpu_fallback_warning(&b, &cpu_devices).is_none());
        let zero_layers = LaunchOptions { gpu_layers: Some(0), ..Default::default() };
        assert!(cpu_fallback_warning(&b, &zero_layers).is_none());
        for args in [
            vec!["-ngl".to_string(), "0".to_string()],
            vec!["-ngl=0".to_string()],
            vec!["--device".to_string(), "none".to_string()],
            vec!["--device=none".to_string()],
        ] {
            let cpu_args = LaunchOptions { extra_args: args, ..Default::default() };
            assert!(cpu_chosen(&cpu_args));
            assert!(cpu_fallback_warning(&b, &cpu_args).is_none());
        }
        // A non-CUDA build is silent too.
        let plain = tempfile::tempdir().unwrap();
        assert!(cpu_fallback_warning(&build(plain.path(), Backend::Vulkan), &opts).is_none());
    }

    #[test]
    fn extra_gpu_layers_win_over_options_gpu_layers_for_the_cpu_choice() {
        let opts = |gpu_layers: Option<u32>, extra: &[&str]| LaunchOptions {
            gpu_layers,
            extra_args: extra.iter().map(|s| (*s).to_string()).collect(),
            ..Default::default()
        };
        assert!(!cpu_chosen(&opts(Some(0), &["-ngl", "20"])), "an extra -ngl 20 wins over gpu_layers = 0");
        assert!(cpu_chosen(&opts(Some(20), &["-ngl", "0"])), "an extra -ngl 0 wins over gpu_layers = 20");
        assert!(cpu_chosen(&opts(Some(0), &[])), "gpu_layers = 0 alone is a CPU choice");
        assert!(!cpu_chosen(&opts(Some(0), &["--gpu-layers=20"])), "the --gpu-layers alias also wins");
    }

    #[test]
    fn an_empty_remembered_list_reasks_and_the_warning_clears_when_a_cuda_device_appears() {
        let t = tempfile::tempdir().unwrap();
        let b = build(t.path(), Backend::Cuda13);
        write(&t.path().join("ggml-cuda.dll"), b"MZ\x00cublas64_13.dll\x00cudart64_13.dll\x00");
        write(&b.server_exe, b"exe");
        devices::remember_devices_answer(t.path(), &b.server_exe, Vec::new());
        assert!(known_no_device_warning(&b).is_some(), "empty remembered list warns before the fix");

        // Add the runtime files beside the executable; its own metadata does not change.
        runtime_files(t.path(), 13);
        let calls = std::cell::Cell::new(0);
        let listed = devices::cached_or_probe(Backend::Cuda13, t.path(), &b.server_exe, || {
            calls.set(calls.get() + 1);
            Ok(vec![cuda_device()])
        })
        .expect("the next start asks again");
        assert_eq!(calls.get(), 1, "the empty remembered list is not reused");
        assert_eq!(listed[0].id, "CUDA0");
        assert!(known_no_device_warning(&b).is_none(), "saved CUDA0 clears the warning");
        assert!(cpu_fallback_warning(&b, &LaunchOptions::default()).is_none(), "and the start notice");
        let again = devices::cached_or_probe(Backend::Cuda13, t.path(), &b.server_exe, || panic!("CUDA0 is remembered")).unwrap();
        assert_eq!(again[0].id, "CUDA0");
    }
}
