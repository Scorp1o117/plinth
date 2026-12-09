//! Which backend device a launch uses, so that the card whose free video memory was read is the card the engine runs on.
//!
//! The hardware probe lists the NVIDIA cards in `nvidia-smi` order (PCI bus order) and the memory estimate reads the one
//! [`HardwareFacts::launch_gpu_index`] names. llama.cpp numbers its own devices (`CUDA0`, `CUDA1`, `Vulkan0`, ...), in
//! CUDA's order unless told otherwise, and a build can see devices the probe does not list (a Vulkan build sees every card,
//! also an integrated one). The numbers of the two lists are therefore not the same thing.
//!
//! * A CUDA build is started with `CUDA_DEVICE_ORDER=PCI_BUS_ID` (the order `nvidia-smi` uses) and `--device CUDA<n>`,
//!   `n` being the probed card's index, and only after the build's own `--list-devices` showed the same cards in the same
//!   order: as many devices as the probe has, with the same names.
//! * For every other backend (Vulkan, HIP, SYCL) and for a CUDA build that lists more or other devices than the probe,
//!   Plinth cannot tell which backend device the probed card is. [`GpuBinding::Unmappable`] says so, and a start that
//!   nobody is watching (auto-load) is refused with `vram_unreadable`. A start from the desktop may go ahead with its
//!   existing warning, and then gets no `--device`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use crate::hardware::{GpuVendor, HardwareFacts};
use crate::types::Backend;

/// One device line of `llama-server --list-devices`: `  CUDA0: NVIDIA GeForce RTX 5070 Ti (16275 MiB, 15037 MiB free)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendDevice {
    /// `CUDA0`, `Vulkan1`, ...
    pub id: String,
    pub name: String,
}

/// How a GPU launch is tied to the probed card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GpuBinding {
    /// Nothing to bind: a CPU build, an engine that takes the probe's index itself (Strata), or no card was probed.
    Unneeded,
    /// Start the engine on this backend device (`--device CUDA1`) with the PCI bus order.
    Device(String),
    /// The probed card cannot be matched to a device of the backend; the sentence says why.
    Unmappable(String),
}

/// The environment variable that makes CUDA number the cards the way `nvidia-smi` does.
pub const CUDA_ORDER: (&str, &str) = ("CUDA_DEVICE_ORDER", "PCI_BUS_ID");

/// The devices in the text `--list-devices` prints (the `Available devices:` block). The CPU is not a device here.
pub fn parse_list_devices(text: &str) -> Vec<BackendDevice> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            let (id, rest) = line.split_once(':')?;
            let id = id.trim();
            let digits = id.trim_start_matches(|c: char| c.is_ascii_alphabetic());
            if id.len() == digits.len() || digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) || id.starts_with("CPU") {
                return None;
            }
            let name = rest.rsplit_once(" (").map_or(rest, |(n, _)| n).trim();
            (!name.is_empty()).then(|| BackendDevice { id: id.to_string(), name: name.to_string() })
        })
        .collect()
}

/// Decides the binding of a CUDA build from what it lists and what the probe saw. Pure, so the decision is tested without a GPU.
pub fn bind_cuda(listed: &[BackendDevice], hw: &HardwareFacts) -> GpuBinding {
    let Some(index) = hw.launch_vendor_index(GpuVendor::Nvidia) else {
        return if hw.gpus.is_empty() { GpuBinding::Unneeded } else { GpuBinding::Unmappable("Plinth has no CUDA device matching the primary card.".into()) };
    };
    let nvidia: Vec<_> = hw.gpus.iter().filter(|g| g.vendor == GpuVendor::Nvidia).collect();
    let listed: Vec<_> = listed.iter().filter(|d| d.id.starts_with("CUDA")).collect();
    if listed.len() != nvidia.len() {
        return GpuBinding::Unmappable(format!(
            "This llama.cpp build sees {} graphics devices and Plinth read {} card{}, so Plinth cannot tell which device is the card whose free video memory it read.",
            listed.len(),
            nvidia.len(),
            if nvidia.len() == 1 { "" } else { "s" }
        ));
    }
    for (i, (d, g)) in listed.iter().zip(nvidia).enumerate() {
        if !d.id.starts_with("CUDA") || !d.name.trim().eq_ignore_ascii_case(g.name.trim()) {
            return GpuBinding::Unmappable(format!(
                "Device {i} of this llama.cpp build is {} ({}) but Plinth read {} there, so Plinth cannot tell which device is the card whose free video memory it read.",
                d.id, d.name, g.name
            ));
        }
    }
    GpuBinding::Device(listed[index].id.clone())
}

/// The binding of a llama.cpp build: CPU needs none, a CUDA build is listed and matched, any other backend cannot be matched.
pub fn bind_llama_build(backend: Backend, server_exe: &Path, hw: &HardwareFacts) -> GpuBinding {
    match backend {
        Backend::Cpu => GpuBinding::Unneeded,
        Backend::Cuda12 | Backend::Cuda13 => {
            if hw.launch_gpu_index().is_none() {
                return GpuBinding::Unneeded;
            }
            match list_devices(server_exe) {
                Ok(listed) => bind_cuda(&listed, hw),
                Err(why) => GpuBinding::Unmappable(format!("Plinth could not list the graphics devices of this llama.cpp build ({why}), so it cannot tell which one is the card whose free video memory it read.")),
            }
        }
        Backend::Vulkan => GpuBinding::Unmappable(
            "A Vulkan build of llama.cpp numbers its devices in its own order and may also see cards Plinth does not read, so Plinth cannot tell which one is the card whose free video memory it read.".into(),
        ),
        // A HIP or SYCL package is not a llama.cpp build; nothing bundles one with llama.cpp, so this is unreachable from
        // the adapter and is answered the way an unmappable backend is rather than by panicking.
        Backend::HipRdna1 | Backend::HipRdna2 | Backend::HipRdna3 | Backend::HipRdna4 | Backend::HipIgpu | Backend::Sycl => {
            GpuBinding::Unmappable(format!("A {} build is not one this binding knows how to list.", backend.label()))
        }
    }
}

type Key = (PathBuf, u64, Option<SystemTime>);

fn cache() -> &'static Mutex<HashMap<Key, Vec<BackendDevice>>> {
    static C: std::sync::OnceLock<Mutex<HashMap<Key, Vec<BackendDevice>>>> = std::sync::OnceLock::new();
    C.get_or_init(Default::default)
}

/// Runs `<server> --list-devices` (a few seconds at most, no model is loaded). A good answer is remembered per file.
pub fn list_devices(server_exe: &Path) -> Result<Vec<BackendDevice>, String> {
    let meta = std::fs::metadata(server_exe).map_err(|e| format!("{}: {e}", server_exe.display()))?;
    let key: Key = (server_exe.to_path_buf(), meta.len(), meta.modified().ok());
    if let Some(v) = cache().lock().unwrap().get(&key) {
        return Ok(v.clone());
    }
    plinth_runtime::dialogs::no_system_error_dialogs();
    let mut cmd = std::process::Command::new(server_exe);
    cmd.arg("--list-devices").env(CUDA_ORDER.0, CUDA_ORDER.1).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    // On Linux the build's libraries sit beside the server, not on the loader's path.
    if !cfg!(windows) {
        if let Some(dir) = server_exe.parent() {
            let mut dirs = vec![dir.to_path_buf()];
            if let Some(have) = std::env::var_os("LD_LIBRARY_PATH") {
                dirs.extend(std::env::split_paths(&have));
            }
            if let Ok(v) = std::env::join_paths(dirs) {
                cmd.env("LD_LIBRARY_PATH", v);
            }
        }
    }
    if let Some(dir) = server_exe.parent() {
        cmd.current_dir(dir);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let (mut out, mut err) = (child.stdout.take(), child.stderr.take());
    let reader = std::thread::spawn(move || {
        use std::io::Read;
        let mut s = String::new();
        if let Some(o) = out.as_mut() {
            let _ = o.read_to_string(&mut s);
        }
        if let Some(e) = err.as_mut() {
            let _ = e.read_to_string(&mut s);
        }
        s
    });
    let t0 = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if t0.elapsed() < Duration::from_secs(30) => std::thread::sleep(Duration::from_millis(50)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("it did not answer in 30 seconds".into());
            }
            Err(e) => return Err(e.to_string()),
        }
    };
    let text = reader.join().unwrap_or_default();
    if !status.success() {
        return Err(format!("it exited with {status}"));
    }
    let devices = parse_list_devices(&text);
    cache().lock().unwrap().insert(key, devices.clone());
    Ok(devices)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::{GpuFacts, GpuVendor};

    fn card(name: &str, total: u64) -> GpuFacts {
        GpuFacts { name: name.into(), vendor: GpuVendor::Nvidia, vram_total_mib: total, vram_free_mib: Some(total / 2), compute_capability: None, driver_version: None }
    }
    fn hw(cards: Vec<GpuFacts>) -> HardwareFacts {
        HardwareFacts { gpus: cards, ram_total_bytes: 32 << 30, ram_free_bytes: Some(16 << 30) }
    }

    #[test]
    fn the_device_list_of_llama_server_is_read() {
        let text = "ggml_cuda_init: found 1 CUDA devices\nAvailable devices:\n  CUDA0: NVIDIA GeForce RTX 5070 Ti (16275 MiB, 15037 MiB free)\n  Vulkan1: Intel(R) UHD Graphics (8000 MiB, 7000 MiB free)\n";
        assert_eq!(
            parse_list_devices(text),
            [
                BackendDevice { id: "CUDA0".into(), name: "NVIDIA GeForce RTX 5070 Ti".into() },
                BackendDevice { id: "Vulkan1".into(), name: "Intel(R) UHD Graphics".into() }
            ]
        );
        assert!(parse_list_devices("Available devices:\n").is_empty());
    }

    #[test]
    fn one_matching_card_is_bound_to_its_index() {
        let listed = parse_list_devices("  CUDA0: NVIDIA GeForce RTX 5070 Ti (16275 MiB, 15037 MiB free)");
        assert_eq!(bind_cuda(&listed, &hw(vec![card("NVIDIA GeForce RTX 5070 Ti", 16303)])), GpuBinding::Device("CUDA0".into()));
    }

    #[test]
    fn an_integrated_intel_card_is_not_part_of_the_cuda_device_list() {
        let listed = parse_list_devices("  CUDA0: RTX 5070 Ti (16303 MiB, 15000 MiB free)\n  Vulkan0: Intel UHD (2048 MiB, 1024 MiB free)");
        let mut intel = card("Intel UHD", 2048);
        intel.vendor = GpuVendor::Intel;
        assert_eq!(bind_cuda(&listed, &hw(vec![intel, card("RTX 5070 Ti", 16303)])), GpuBinding::Device("CUDA0".into()));
    }

    #[test]
    fn the_biggest_card_is_the_one_that_is_named_when_there_are_two() {
        let listed = parse_list_devices("  CUDA0: Small (8000 MiB, 1 MiB free)\n  CUDA1: Big (24000 MiB, 1 MiB free)");
        assert_eq!(bind_cuda(&listed, &hw(vec![card("Small", 8000), card("Big", 24000)])), GpuBinding::Device("CUDA1".into()));
    }

    #[test]
    fn a_backend_that_sees_more_devices_than_the_probe_cannot_be_mapped() {
        let listed = parse_list_devices("  CUDA0: NVIDIA GeForce RTX 5070 Ti (16275 MiB, 15037 MiB free)\n  CUDA1: NVIDIA GeForce RTX 3060 (12000 MiB, 11000 MiB free)");
        match bind_cuda(&listed, &hw(vec![card("NVIDIA GeForce RTX 5070 Ti", 16303)])) {
            GpuBinding::Unmappable(why) => assert!(why.contains("sees 2") && why.contains("read 1 card"), "{why}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_different_name_at_the_same_place_cannot_be_mapped() {
        let listed = parse_list_devices("  CUDA0: NVIDIA GeForce RTX 3060 (12000 MiB, 11000 MiB free)");
        assert!(matches!(bind_cuda(&listed, &hw(vec![card("NVIDIA GeForce RTX 5070 Ti", 16303)])), GpuBinding::Unmappable(_)));
    }

    #[test]
    fn vulkan_is_never_mapped_and_a_cpu_build_needs_no_binding() {
        let h = hw(vec![card("NVIDIA GeForce RTX 5070 Ti", 16303)]);
        assert!(matches!(bind_llama_build(Backend::Vulkan, Path::new("x"), &h), GpuBinding::Unmappable(_)));
        assert_eq!(bind_llama_build(Backend::Cpu, Path::new("x"), &h), GpuBinding::Unneeded);
        // no probed card: nothing to bind (the fit check refuses a GPU start with no card on its own)
        assert_eq!(bind_llama_build(Backend::Cuda12, Path::new("x"), &hw(vec![])), GpuBinding::Unneeded);
    }

    #[test]
    fn a_build_that_cannot_be_run_cannot_be_mapped() {
        let h = hw(vec![card("NVIDIA GeForce RTX 5070 Ti", 16303)]);
        assert!(matches!(bind_llama_build(Backend::Cuda12, Path::new("D:/definitely/not/there/llama-server.exe"), &h), GpuBinding::Unmappable(_)));
    }
}
