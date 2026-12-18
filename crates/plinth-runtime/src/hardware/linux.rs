//! Linux GPU detection from sysfs and `rocm-smi`, for the hardware profile.
//!
//! `nvidia-smi` remains the NVIDIA authority. For everything else (and for an NVIDIA card when
//! `nvidia-smi` is missing) the profile reads `/sys/class/drm/card*`: the PCI vendor id names the
//! vendor, `device` the chip, and `mem_info_vram_total` (amdgpu) repeats the memory size. The device's
//! `uevent` names the PCI slot, which is what tells the probe that this card and an `nvidia-smi` entry
//! describe the same card ([`crate::hardware::dedupe_gpus`]).
//!
//! Names: sysfs carries no marketing name, so an AMD card is named from its PCI device id table
//! for the parts Plinth's engine packages cover; a part outside the table keeps a plain
//! `AMD Radeon (PCI 1002:744c)` name, which [`crate::hardware::summary`] and the engine gates
//! treat as an unknown family rather than guessing. Intel parts are named by their device id the
//! same way (`Intel Arc …` only for the ids Plinth recognises, `Intel Graphics (PCI …)` otherwise).
//!
//! VRAM free is read from `rocm-smi --showmeminfo vram` when the tool runs (its own numbers), and
//! left unknown otherwise: sysfs has no free figure for AMD, and an invented one would be worse
//! than none. A probe that cannot run degrades to the sysfs list alone, or to nothing — it never
//! fails the profile.

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::{normalize_pci_bus_id, GpuInfo, GpuSource, GpuVendor};

/// A DRM card read from sysfs, before any tool fills in the free memory.
#[derive(Debug, Clone, PartialEq)]
pub struct SysfsGpu {
    pub index: usize,
    pub vendor: GpuVendor,
    pub device_id: u16,
    /// The PCI bus id the DRM card sits on (`0000:01:00.0`), when the device folder names it.
    pub pci_bus_id: Option<String>,
    pub name: String,
    pub integrated: bool,
    pub vram_total_mib: Option<u64>,
}

/// PCI vendor ids of the GPU vendors Plinth distinguishes.
const VENDOR_NVIDIA: u16 = 0x10de;
const VENDOR_AMD: u16 = 0x1002;
const VENDOR_INTEL: u16 = 0x8086;

/// The `version` file of a DRM card's connector folder says which connector a `cardN` is; a
/// render-only card (`cardN-DP-1` absent, only `renderD*`) is still a compute card. Plinth counts
/// every `card*` with a `device` link — the display connectors hang below it, not beside it.
pub fn read_sysfs(root: &Path) -> Vec<SysfsGpu> {
    let Ok(rd) = std::fs::read_dir(root.join("class/drm")) else { return Vec::new() };
    let mut cards: Vec<(usize, PathBuf)> = Vec::new();
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(rest) = name.strip_prefix("card") else { continue };
        // `card0` is a GPU; `card0-DP-1`, `card0-eDP-1` are its connectors.
        if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(index) = rest.parse::<usize>() else { continue };
        cards.push((index, e.path()));
    }
    cards.sort_by_key(|(i, _)| *i);
    cards.iter().filter_map(|(index, dir)| read_card(*index, dir)).collect()
}

fn read_card(index: usize, dir: &Path) -> Option<SysfsGpu> {
    let device = dir.join("device");
    let vendor: u16 = parse_hex_id(&std::fs::read_to_string(device.join("vendor")).ok()?)?;
    let device_id: u16 = parse_hex_id(&std::fs::read_to_string(device.join("device")).ok()?)?;
    let vendor = match vendor {
        VENDOR_NVIDIA => GpuVendor::Nvidia,
        VENDOR_AMD => GpuVendor::Amd,
        VENDOR_INTEL => GpuVendor::Intel,
        _ => return None, // a vendor Plinth cannot name a backend for: not a card it can use
    };
    // amdgpu exposes the VRAM size; i915 only exposes it per-client, so Intel stays unknown rather than 0.
    let vram_total_mib = std::fs::read_to_string(device.join("mem_info_vram_total")).ok().and_then(|s| s.trim().parse::<u64>().ok()).map(|b| b / (1024 * 1024));
    let (name, integrated) = marketing_name(vendor, device_id);
    Some(SysfsGpu { index, vendor, device_id, pci_bus_id: pci_bus_id(&device), name, integrated, vram_total_mib })
}

/// The PCI slot of a DRM card. sysfs exposes it in the device's `uevent` (`PCI_SLOT_NAME=0000:01:00.0`); the
/// `device` folder is also a symlink whose target ends in the same id, which is the fallback for a tree that has
/// no `uevent` file. Anything else is not an identity: a card without one is listed and never merged by name.
fn pci_bus_id(device: &Path) -> Option<String> {
    let from_uevent = std::fs::read_to_string(device.join("uevent"))
        .ok()
        .and_then(|text| text.lines().find_map(|l| l.strip_prefix("PCI_SLOT_NAME=").map(str::to_string)))
        .and_then(|id| normalize_pci_bus_id(&id));
    from_uevent.or_else(|| {
        let target = std::fs::read_link(device).ok()?;
        target.file_name().and_then(|n| n.to_str()).and_then(normalize_pci_bus_id)
    })
}

/// `0x744c` (with or without the `0x`) as a number; anything else is not a PCI id.
pub fn parse_hex_id(text: &str) -> Option<u16> {
    let t = text.trim().strip_prefix("0x").unwrap_or_else(|| text.trim());
    u16::from_str_radix(t, 16).ok()
}

/// The marketing name and integrated flag for a vendor + PCI device id, from the ids Plinth's
/// engine packages cover. An unlisted part keeps a plain name that still says the vendor — the
/// family stays unknown, which the gates already handle by not guessing a package.
pub fn marketing_name(vendor: GpuVendor, device_id: u16) -> (String, bool) {
    match vendor {
        GpuVendor::Amd => match device_id {
            // RDNA 4 (gfx1200/1201): RX 9070/9060 class.
            0x7550 | 0x7551 | 0x7552 | 0x7590 => ("AMD Radeon RX 9070 XT".into(), false),
            0x744c => ("AMD Radeon RX 7900 XTX".into(), false),
            0x747e => ("AMD Radeon RX 7800 XT".into(), false),
            0x7480 => ("AMD Radeon RX 7600".into(), false),
            0x7460 | 0x7461 => ("AMD Radeon PRO V710".into(), false),
            0x73bf => ("AMD Radeon RX 6800 XT".into(), false),
            0x73df => ("AMD Radeon RX 6700 XT".into(), false),
            0x73ff => ("AMD Radeon RX 6600 XT".into(), false),
            0x1586 => ("AMD Radeon Graphics (Strix Halo)".into(), true),
            _ => (format!("AMD Radeon (PCI 1002:{device_id:04x})"), false),
        },
        GpuVendor::Intel => match device_id {
            // Battlemage: B570 (0xe20c) / B580 (0xe20b), Alchemist (0x56a0 A770, 0x56a1 A750, 0x56a2 A580).
            0xe20c => ("Intel(R) Arc(TM) B570 Graphics".into(), false),
            0xe20b => ("Intel(R) Arc(TM) B580 Graphics".into(), false),
            0x56a0 | 0x56a1 | 0x56a2 => ("Intel(R) Arc(TM) A770 Graphics".into(), false),
            _ => (format!("Intel Graphics (PCI 8086:{device_id:04x})"), true),
        },
        GpuVendor::Nvidia => (format!("NVIDIA (PCI 10de:{device_id:04x})"), false),
        GpuVendor::Other => (format!("Graphics (PCI {device_id:04x})"), false),
    }
}

/// Free VRAM per GPU index from `rocm-smi --showmeminfo vram` output (MiB). The tool is optional:
/// when it is absent or answers something else, the map is empty and the figures stay unknown.
pub fn parse_rocm_smi_meminfo(text: &str) -> Vec<(usize, Option<u64>)> {
    // Lines look like:
    //   GPU[0]          : VRAM Total Memory (B): 25769803776
    //   GPU[0]          : VRAM Total Used Memory (B): 1234567890
    let mut by_gpu: std::collections::BTreeMap<usize, (Option<u64>, Option<u64>)> = std::collections::BTreeMap::new();
    for line in text.lines() {
        let Some(rest) = line.trim().strip_prefix("GPU[") else { continue };
        let Some((idx, tail)) = rest.split_once(']') else { continue };
        let Ok(index) = idx.trim().parse::<usize>() else { continue };
        let Some((_, value)) = tail.rsplit_once(':') else { continue };
        let bytes: u64 = match value.trim().split_whitespace().next() {
            Some(v) => v.parse().unwrap_or(0),
            None => continue,
        };
        let e = by_gpu.entry(index).or_default();
        if tail.contains("Total Memory") && !tail.contains("Used") {
            e.0 = Some(bytes);
        } else if tail.contains("Used Memory") {
            e.1 = Some(bytes);
        }
    }
    by_gpu
        .into_iter()
        .map(|(i, (total, used))| {
            let free = match (total, used) {
                (Some(t), Some(u)) => Some(t.saturating_sub(u) / (1024 * 1024)),
                _ => None,
            };
            (i, free)
        })
        .collect()
}

/// Runs `rocm-smi --showmeminfo vram` with a short deadline; `None` when it cannot run.
pub fn rocm_smi_free_mib() -> Vec<(usize, Option<u64>)> {
    match crate::util::run_with_timeout("rocm-smi", &["--showmeminfo", "vram"], Duration::from_millis(900)) {
        Ok(text) => parse_rocm_smi_meminfo(&text),
        Err(_) => Vec::new(),
    }
}

/// The sysfs GPUs as profile entries, with the rocm-smi free figures merged in by index when the
/// tool answered. `source` names the registry-equivalent source these came from.
pub fn sysfs_gpus(root: &Path, rocm_free: &[(usize, Option<u64>)]) -> Vec<GpuInfo> {
    read_sysfs(root)
        .into_iter()
        .map(|g| {
            let free = rocm_free.iter().find(|(i, _)| *i == g.index).and_then(|(_, f)| *f);
            GpuInfo {
                name: g.name,
                vendor: g.vendor,
                integrated: g.integrated,
                virtual_display: false,
                vram_total_mib: g.vram_total_mib,
                vram_free_mib: free,
                driver_version: None,
                compute_capability: None,
                pci_bus_id: g.pci_bus_id,
                uuid: None,
                source: GpuSource::Sysfs,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(root: &Path, index: usize, vendor: &str, device: &str, vram: Option<u64>) {
        let dev = root.join("class/drm").join(format!("card{index}")).join("device");
        std::fs::create_dir_all(&dev).unwrap();
        std::fs::write(dev.join("vendor"), vendor).unwrap();
        std::fs::write(dev.join("device"), device).unwrap();
        if let Some(v) = vram {
            std::fs::write(dev.join("mem_info_vram_total"), format!("{v}\n")).unwrap();
        }
        // a connector folder beside card0 must not become a second GPU
        let conn = root.join("class/drm").join(format!("card{index}-DP-1"));
        std::fs::create_dir_all(&conn).unwrap();
    }

    #[test]
    fn sysfs_cards_are_named_by_vendor_and_device() {
        let t = tempfile::tempdir().unwrap();
        card(t.path(), 0, "0x1002\n", "0x744c\n", Some(20_480 << 20)); // Navi 31
        std::fs::write(t.path().join("class/drm/card0/device/uevent"), "DRIVER=amdgpu\nPCI_CLASS=30000\nPCI_SLOT_NAME=0000:03:00.0\n").unwrap();
        card(t.path(), 1, "0x8086\n", "0x7d55\n", None); // Intel device outside Arc table: integrated, plain name
        card(t.path(), 2, "0x10de\n", "0x2c02\n", None);
        card(t.path(), 3, "0x1234\n", "0x0001\n", None); // unknown vendor: not listed

        let gpus = read_sysfs(t.path());
        assert_eq!(gpus.len(), 3, "{gpus:?}");
        assert_eq!(gpus[0].vendor, GpuVendor::Amd);
        assert_eq!(gpus[0].name, "AMD Radeon RX 7900 XTX");
        assert_eq!(gpus[0].vram_total_mib, Some(20_480));
        assert_eq!(gpus[0].pci_bus_id.as_deref(), Some("0000:03:00.0"), "the slot comes from sysfs' uevent");
        assert!(!gpus[0].integrated);
        assert_eq!(gpus[1].vendor, GpuVendor::Intel);
        assert!(gpus[1].pci_bus_id.is_none(), "a card whose tree has no uevent or device link keeps no identity");
        assert!(gpus[1].name.starts_with("Intel Graphics (PCI"), "{}", gpus[1].name);
        assert!(gpus[1].integrated);
        assert_eq!(gpus[2].vendor, GpuVendor::Nvidia);
    }

    #[test]
    fn an_unlisted_amd_part_is_named_plainly_not_guessed() {
        let (name, integrated) = marketing_name(GpuVendor::Amd, 0x9999);
        assert_eq!(name, "AMD Radeon (PCI 1002:9999)");
        assert!(!integrated);
        let (name, integrated) = marketing_name(GpuVendor::Intel, 0xe20b);
        assert_eq!(name, "Intel(R) Arc(TM) B580 Graphics");
        assert!(!integrated);
        assert_eq!(parse_hex_id("0x744c\n"), Some(0x744c));
        assert_eq!(parse_hex_id("744c"), Some(0x744c));
        assert_eq!(parse_hex_id("nope"), None);
    }

    #[test]
    fn rocm_smi_meminfo_gives_free_vram_per_gpu() {
        let text = "\
GPU[0]          \t\t: VRAM Total Memory (B): 25769803776\n\
GPU[0]          \t\t: VRAM Total Used Memory (B): 1073741824\n\
GPU[1]          \t\t: VRAM Total Memory (B): 17179869184\n\
";
        let free = parse_rocm_smi_meminfo(text);
        // 24 GiB total, 1 GiB used -> 23 GiB free; GPU 1 has no used figure, so no free figure is invented.
        assert_eq!(free, vec![(0, Some(23 * 1024)), (1, None)], "{free:?}");
        assert!(parse_rocm_smi_meminfo("nothing useful\n").is_empty());
    }

    #[test]
    fn sysfs_merges_rocm_free_figures_by_index() {
        let t = tempfile::tempdir().unwrap();
        card(t.path(), 0, "0x1002\n", "0x744c\n", Some(20_480 << 20));
        let gpus = sysfs_gpus(t.path(), &[(0, Some(19_000))]);
        assert_eq!(gpus.len(), 1);
        assert_eq!(gpus[0].vram_free_mib, Some(19_000));
        assert_eq!(gpus[0].source, GpuSource::Sysfs);
        // and without the tool the figure is honestly absent
        let gpus = sysfs_gpus(t.path(), &[]);
        assert_eq!(gpus[0].vram_free_mib, None);
    }

    #[test]
    fn a_missing_sysfs_tree_reads_as_no_gpus() {
        let t = tempfile::tempdir().unwrap();
        assert!(read_sysfs(t.path()).is_empty());
    }
}
