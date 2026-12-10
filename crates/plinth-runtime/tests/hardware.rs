//! The probe against the real machine, and with every optional source missing.
//! Each test is its own process-wide environment, so the degraded case lives in its own file
//! section guarded by a lock.

use std::sync::Mutex;

#[cfg(windows)]
use plinth_runtime::hardware::{GpuClass, HardwareProfile, MediaType, NoteLevel};

#[cfg(windows)]
static ENV_LOCK: Mutex<()> = Mutex::new(());

#[cfg(windows)]
#[test]
fn probe_fills_the_basic_fields_quickly_and_serialises() {
    let _g = ENV_LOCK.lock().unwrap();
    let p = HardwareProfile::probe();
    assert!(p.memory.as_ref().unwrap().total_bytes > 1 << 30);
    assert!(p.cpu.as_ref().unwrap().logical_cores >= 1);
    assert!(!p.volumes.is_empty());
    assert!(p.volumes.iter().all(|v| v.free_bytes <= v.total_bytes));
    assert!(p.os.as_ref().unwrap().build.unwrap() >= 10240);
    assert!(p.summary.headline.is_some() && p.summary.cpu.is_some());
    // Generous bound for a loaded CI machine; the measured time is reported by `plinth hw`.
    assert!(p.probe_ms < 4000, "probe took {} ms", p.probe_ms);

    let json = serde_json::to_string(&p).unwrap();
    let back: HardwareProfile = serde_json::from_str(&json).unwrap();
    assert_eq!(back, p);
}

#[cfg(windows)]
#[test]
fn probe_degrades_field_by_field_without_nvidia_smi_and_powershell() {
    let _g = ENV_LOCK.lock().unwrap();
    std::env::set_var("PLINTH_NVIDIA_SMI", r"Z:\definitely\missing\nvidia-smi.exe");
    std::env::set_var("PLINTH_POWERSHELL", r"Z:\definitely\missing\powershell.exe");
    let p = HardwareProfile::probe();
    std::env::remove_var("PLINTH_NVIDIA_SMI");
    std::env::remove_var("PLINTH_POWERSHELL");

    // Nothing failed as a whole.
    assert!(p.memory.is_some() && p.cpu.is_some() && p.os.is_some());
    assert!(!p.volumes.is_empty());
    // The NVIDIA-only fields are empty, and the notes say why.
    assert!(p.cuda_driver_version.is_none());
    assert!(p.gpus.iter().all(|g| g.compute_capability.is_none() && g.vram_free_mib.is_none()));
    let note = |f: &str| p.notes.iter().find(|n| n.field == f).unwrap_or_else(|| panic!("no note for {f}"));
    assert_eq!(note("gpus.nvidia").level, NoteLevel::Degraded);
    assert_eq!(note("cuda_driver_version").level, NoteLevel::Missing);
    // Media types still come from the storage stack, without PowerShell.
    assert_eq!(note("volumes.media_type").level, NoteLevel::Degraded);
    assert!(p.volumes.iter().filter(|v| v.fixed).any(|v| v.media_type != MediaType::Unknown));
    // The NVIDIA card is still visible through the registry, with its VRAM.
    if let Some(g) = p.gpus.iter().find(|g| g.name.contains("NVIDIA")) {
        assert!(g.vram_total_mib.unwrap() > 1024);
        assert_ne!(p.summary.gpu_class, GpuClass::None);
    }
}

/// Linux/Unix: the probe fills the basic fields from `/proc` and `statvfs` without any Windows source.
#[cfg(all(unix, not(target_os = "macos")))]
#[test]
fn probe_fills_the_basic_fields_on_linux() {
    use plinth_runtime::hardware::HardwareProfile;
    let p = HardwareProfile::probe();
    assert!(p.memory.as_ref().unwrap().total_bytes > 1 << 30, "meminfo on the CI runner");
    assert!(p.cpu.as_ref().unwrap().logical_cores >= 1);
    assert!(!p.volumes.is_empty(), "the root volume");
    assert!(p.os.is_some(), "os-release");
    // One entry per PCI slot: nvidia-smi and sysfs describe the same card, and the profile lists it once.
    let mut slots = std::collections::HashSet::new();
    for g in &p.gpus {
        if let Some(slot) = g.pci_bus_id.as_deref().and_then(plinth_runtime::hardware::normalize_pci_bus_id) {
            assert!(slots.insert(slot.clone()), "two profile entries for PCI slot {slot}: {g:?}");
        }
    }
    let json = serde_json::to_string(&p).unwrap();
    let back: HardwareProfile = serde_json::from_str(&json).unwrap();
    assert_eq!(back, p);
}
