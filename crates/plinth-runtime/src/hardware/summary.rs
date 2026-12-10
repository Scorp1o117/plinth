//! A structured summary of a [`HardwareProfile`] for beginners.
//!
//! The summary is codes with parameters (see `plinth_core::msg`); the UI and the CLI word them from the catalogs, so
//! this crate builds no Chinese or English sentence. The messages describe the raw fields, they do not replace them.
//! Model-size advice is a rough rule of thumb for 4-bit quantised models (about 0.6 GB of weights per billion
//! parameters plus working memory); the exact per-model verdict comes from plinth-hub's estimator.

use plinth_core::msg::{Code, Coded};
use serde::{Deserialize, Serialize};

use super::{GpuVendor, HardwareProfile, MediaType, VolumeInfo};

const MIB: u64 = 1024 * 1024;
const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

/// Coarse GPU tier, by dedicated video memory of the best discrete GPU.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuClass {
    /// No usable discrete GPU found (or its memory is unknown).
    #[default]
    None,
    /// Under 6 GB.
    Entry,
    /// 6 to 10 GB (8 GB cards).
    Mainstream,
    /// 10 to 14 GB (12 GB cards).
    Upper,
    /// 14 to 20 GB (16 GB cards).
    HighEnd,
    /// 20 to 28 GB (24 GB cards).
    Enthusiast,
    /// 28 GB and more.
    Workstation,
}

impl GpuClass {
    pub fn from_vram_mib(mib: u64) -> GpuClass {
        let gb = mib as f64 / 1024.0;
        match gb {
            g if g < 6.0 => GpuClass::Entry,
            g if g < 10.0 => GpuClass::Mainstream,
            g if g < 14.0 => GpuClass::Upper,
            g if g < 20.0 => GpuClass::HighEnd,
            g if g < 28.0 => GpuClass::Enthusiast,
            _ => GpuClass::Workstation,
        }
    }

    /// The `class` parameter of the messages: the catalogs pick the tier name and the advice with `select`.
    pub fn as_str(self) -> &'static str {
        match self {
            GpuClass::None => "none",
            GpuClass::Entry => "entry",
            GpuClass::Mainstream => "mainstream",
            GpuClass::Upper => "upper",
            GpuClass::HighEnd => "high_end",
            GpuClass::Enthusiast => "enthusiast",
            GpuClass::Workstation => "workstation",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HardwareSummary {
    /// One line: the machine in a sentence.
    pub headline: Option<Coded>,
    pub cpu: Option<Coded>,
    pub memory: Option<Coded>,
    pub gpu: Option<Coded>,
    pub gpu_class: GpuClass,
    /// What model sizes this machine suits (rough, for 4-bit quantised models).
    pub suits: Option<Coded>,
    /// One message per fixed drive, or a single "not recognised".
    pub storage: Vec<Coded>,
    pub tips: Vec<Coded>,
}

fn gib(bytes: u64) -> f64 {
    bytes as f64 / GIB
}

fn media_str(m: MediaType) -> &'static str {
    match m {
        MediaType::Nvme => "nvme",
        MediaType::Ssd => "ssd",
        MediaType::Hdd => "hdd",
        MediaType::Unknown => "unknown",
    }
}

/// The one storage line for a volume. The wording is the platform's own: Windows names a volume by its drive
/// letter, Unix by its mount point, and `Drive /` is not a sentence either of them says.
#[cfg(windows)]
fn storage_line(v: &VolumeInfo) -> Coded {
    Coded::new(Code::HwDrive)
        .with("mount", v.mount.chars().next().map(|c| c.to_ascii_uppercase().to_string()).unwrap_or_default())
        .with("media", media_str(v.media_type))
        .with("free", v.free_bytes)
        .with("total", v.total_bytes)
}

#[cfg(not(windows))]
fn storage_line(v: &VolumeInfo) -> Coded {
    Coded::new(Code::HwVolume)
        .with("mount", v.mount.clone())
        .with("media", media_str(v.media_type))
        .with("free", v.free_bytes)
        .with("total", v.total_bytes)
}

impl HardwareSummary {
    pub fn describe(p: &HardwareProfile) -> HardwareSummary {
        let mut tips = Vec::new();

        let cpu = match &p.cpu {
            Some(c) => Some(match c.physical_cores {
                Some(n) => Coded::new(Code::HwCpu).with("name", c.name.clone()).with("cores", n).with("threads", c.logical_cores),
                None => Coded::new(Code::HwCpuThreads).with("name", c.name.clone()).with("threads", c.logical_cores),
            }),
            None => Some(Coded::new(Code::HwCpuUnknown)),
        };

        let memory = match &p.memory {
            Some(m) => Coded::new(Code::HwMemory).with("total", m.total_bytes).with("free", m.free_bytes),
            None => Coded::new(Code::HwMemoryUnknown),
        };

        let best = p.best_gpu();
        let (gpu_class, gpu) = match best {
            Some(g) => match g.vram_total_mib {
                Some(mib) => {
                    let class = GpuClass::from_vram_mib(mib);
                    let cc = match &g.compute_capability {
                        Some(c) if g.vendor == GpuVendor::Nvidia => Some(c.clone()),
                        _ => None,
                    };
                    (
                        class,
                        Coded::new(Code::HwGpu)
                            .with("name", g.name.clone())
                            .with("vram", mib * MIB)
                            .with("free", g.vram_free_mib.map(|f| serde_json::Value::from(f * MIB)).unwrap_or(serde_json::Value::Null))
                            .with("cc", cc.map(serde_json::Value::from).unwrap_or(serde_json::Value::Null))
                            .with("class", class.as_str()),
                    )
                }
                None => (GpuClass::None, Coded::new(Code::HwGpuNoVram).with("name", g.name.clone())),
            },
            None => match p.gpus.iter().find(|g| !g.virtual_display) {
                Some(g) => (GpuClass::None, Coded::new(Code::HwGpuIntegrated).with("name", g.name.clone())),
                None => (GpuClass::None, Coded::new(Code::HwGpuNone)),
            },
        };

        if let Some(g) = best {
            if g.vendor != GpuVendor::Nvidia {
                tips.push(Coded::new(Code::HwTipNotNvidia));
            }
            if g.vendor == GpuVendor::Nvidia && p.cuda_driver_version.is_none() {
                tips.push(Coded::new(Code::HwTipNoCuda));
            }
        }
        if let (Some(g), Some(m)) = (best, &p.memory) {
            if let Some(mib) = g.vram_total_mib {
                let vram = mib as f64 / 1024.0;
                if gib(m.total_bytes) >= vram * 2.0 && vram >= 8.0 {
                    tips.push(Coded::new(Code::HwTipRamBig).with("ram", m.total_bytes));
                }
            }
        }
        if let Some(m) = &p.memory {
            if gib(m.total_bytes) < 16.0 {
                tips.push(Coded::new(Code::HwTipRamSmall));
            }
        }

        let suits = Coded::new(Code::HwSuits).with("class", gpu_class.as_str());

        let fixed: Vec<_> = p.volumes.iter().filter(|v| v.fixed).collect();
        let storage = if fixed.is_empty() {
            vec![Coded::new(Code::HwStorageUnknown)]
        } else {
            fixed.iter().map(|v| storage_line(v)).collect()
        };
        if let Some(best_disk) = fixed.iter().max_by_key(|v| v.free_bytes) {
            if best_disk.free_bytes < 50 * (1u64 << 30) {
                tips.push(Coded::new(Code::HwTipDiskLow).with("free", best_disk.free_bytes));
            }
            if best_disk.media_type == MediaType::Hdd {
                tips.push(Coded::new(Code::HwTipHdd));
            }
        }

        let headline = match (best, &p.memory) {
            (Some(g), Some(m)) if g.vram_total_mib.is_some() => {
                Coded::new(Code::HwHeadlineGpu).with("name", g.name.clone()).with("ram", m.total_bytes).with("class", gpu_class.as_str())
            }
            (_, Some(m)) => Coded::new(Code::HwHeadlineRam).with("ram", m.total_bytes).with("class", gpu_class.as_str()),
            _ => Coded::new(Code::HwHeadlineClass).with("class", gpu_class.as_str()),
        };

        HardwareSummary { headline: Some(headline), cpu, memory: Some(memory), gpu: Some(gpu), gpu_class, suits: Some(suits), storage, tips }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::*;

    fn profile(vram_mib: Option<u64>, ram_gib: u64, vendor: GpuVendor, media: MediaType) -> HardwareProfile {
        HardwareProfile {
            cpu: Some(CpuInfo { name: "Test CPU".into(), physical_cores: Some(8), logical_cores: 16, max_mhz: None }),
            memory: Some(MemoryInfo { total_bytes: ram_gib << 30, free_bytes: (ram_gib / 2) << 30 }),
            gpus: vec![GpuInfo {
                name: "Test GPU".into(),
                vendor,
                integrated: false,
                virtual_display: false,
                vram_total_mib: vram_mib,
                vram_free_mib: None,
                driver_version: None,
                compute_capability: Some("8.9".into()),
                pci_bus_id: None,
                uuid: None,
                source: GpuSource::NvidiaSmi,
            }],
            cuda_driver_version: Some("13.0".into()),
            volumes: vec![VolumeInfo {
                mount: "D:\\".into(),
                label: None,
                filesystem: None,
                total_bytes: 2000 << 30,
                free_bytes: 1000 << 30,
                media_type: media,
                disk_model: None,
                fixed: true,
            }],
            os: None,
            summary: HardwareSummary::default(),
            notes: vec![],
            probe_ms: 0,
        }
    }

    #[test]
    fn tiers_follow_vram() {
        assert_eq!(GpuClass::from_vram_mib(4096), GpuClass::Entry);
        assert_eq!(GpuClass::from_vram_mib(8188), GpuClass::Mainstream);
        assert_eq!(GpuClass::from_vram_mib(12288), GpuClass::Upper);
        assert_eq!(GpuClass::from_vram_mib(16303), GpuClass::HighEnd);
        assert_eq!(GpuClass::from_vram_mib(24564), GpuClass::Enthusiast);
        assert_eq!(GpuClass::from_vram_mib(49140), GpuClass::Workstation);
    }

    fn codes(v: &[Coded]) -> Vec<Code> {
        v.iter().map(|c| c.code).collect()
    }

    #[test]
    fn sixteen_gb_card_summary_is_codes_with_parameters() {
        let p = profile(Some(16303), 64, GpuVendor::Nvidia, MediaType::Nvme);
        let s = HardwareSummary::describe(&p);
        assert_eq!(s.gpu_class, GpuClass::HighEnd);
        let gpu = s.gpu.as_ref().unwrap();
        assert_eq!(gpu.code, Code::HwGpu);
        assert_eq!(gpu.params["vram"], 16303u64 * MIB);
        assert_eq!(gpu.params["class"], "high_end");
        assert_eq!(gpu.params["cc"], "8.9");
        assert!(gpu.params["free"].is_null());
        assert_eq!(s.suits.as_ref().unwrap().params["class"], "high_end");
        assert_eq!(s.storage[0].params["media"], "nvme");
        assert_eq!(s.headline.as_ref().unwrap().params["name"], "Test GPU");
        assert!(codes(&s.tips).contains(&Code::HwTipRamBig));
        for c in s.tips.iter().chain(s.storage.iter()).chain([&gpu.clone()]) {
            assert!(c.missing().is_empty(), "{:?}", c);
        }
    }

    #[test]
    fn a_virtual_display_never_sets_the_card_or_the_class() {
        // issue #60: the virtual screen's larger memory must not become the number the summary shows
        let mut p = profile(Some(20_480), 32, GpuVendor::Amd, MediaType::Nvme);
        p.gpus[0].name = "AMD Radeon RX 7900 XT".into();
        let screen = GpuInfo {
            name: "Virtual Display".into(),
            vendor: GpuVendor::Other,
            integrated: false,
            virtual_display: true,
            vram_total_mib: Some(65_536),
            vram_free_mib: None,
            driver_version: None,
            compute_capability: None,
            pci_bus_id: None,
            uuid: None,
            source: GpuSource::Registry,
        };
        p.gpus.insert(0, screen.clone());
        let s = HardwareSummary::describe(&p);
        assert_eq!(s.gpu_class, GpuClass::Enthusiast);
        assert_eq!(s.gpu.as_ref().unwrap().params["name"], "AMD Radeon RX 7900 XT");
        assert_eq!(s.headline.as_ref().unwrap().params["name"], "AMD Radeon RX 7900 XT");
        // a machine with nothing but a virtual display has no card to report
        p.gpus.retain(|g| g.virtual_display);
        let only_virtual = HardwareSummary::describe(&p);
        assert_eq!(only_virtual.gpu_class, GpuClass::None);
        assert_eq!(only_virtual.gpu.as_ref().unwrap().code, Code::HwGpuNone);
        assert_eq!(only_virtual.headline.as_ref().unwrap().code, Code::HwHeadlineRam);
        assert!(screen.virtual_display);
    }

    #[test]
    fn missing_gpu_and_hdd_give_tips_not_panics() {
        let mut p = profile(None, 8, GpuVendor::Amd, MediaType::Hdd);
        p.gpus.clear();
        let s = HardwareSummary::describe(&p);
        assert_eq!(s.gpu_class, GpuClass::None);
        assert_eq!(s.gpu.as_ref().unwrap().code, Code::HwGpuNone);
        assert!(codes(&s.tips).contains(&Code::HwTipRamSmall));
        assert!(codes(&s.tips).contains(&Code::HwTipHdd));
        let mut q = profile(Some(8192), 32, GpuVendor::Amd, MediaType::Ssd);
        q.cuda_driver_version = None;
        assert!(codes(&HardwareSummary::describe(&q).tips).contains(&Code::HwTipNotNvidia));
    }

    #[cfg(not(windows))]
    #[test]
    fn a_unix_volume_is_named_by_its_mount_point() {
        let mut p = profile(Some(8192), 32, GpuVendor::Nvidia, MediaType::Nvme);
        p.volumes[0].mount = "/".into();
        p.volumes[0].free_bytes = 100 << 30;
        p.volumes[0].total_bytes = 200 << 30;
        let s = HardwareSummary::describe(&p);
        assert_eq!(s.storage[0].code, Code::HwVolume, "no 'Drive /' on Linux");
        assert_eq!(s.storage[0].params["mount"], "/");
        // the Windows-only wording stays reachable in the catalog, but is not what a Linux profile uses
        assert_ne!(s.storage[0].code, Code::HwDrive);
    }
}
