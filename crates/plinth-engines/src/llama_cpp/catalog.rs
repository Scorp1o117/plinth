//! Pinned llama.cpp release assets and the rule that picks one for a PC.
//!
//! The pins (URL, size, SHA-256) come from the prototype's `install-manifest.json` for release
//! `b12971` (commit `b9fcf77a4`). A downloaded asset is only used when its SHA-256 matches.

use crate::hardware::{GpuVendor, HardwareFacts};
use crate::types::Backend;

pub const RELEASE: &str = "b12971";
pub const COMMIT: &str = "b9fcf77a4";
const BASE: &str = "https://github.com/ggml-org/llama.cpp/releases/download/b12971";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Asset {
    pub file: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

impl Asset {
    pub fn url(&self) -> String {
        format!("{BASE}/{}", self.file)
    }
}

const CUDA12_BIN: Asset = Asset {
    file: "llama-b12971-bin-win-cuda-12.4-x64.zip",
    size: 375_547_459,
    sha256: "9d7770cdd0b33fda056b637ff158d6ae30626b5a1977349516143e8818a89d02",
};
const CUDA12_RT: Asset = Asset {
    file: "cudart-llama-bin-win-cuda-12.4-x64.zip",
    size: 391_443_627,
    sha256: "8c79a9b226de4b3cacfd1f83d24f962d0773be79f1e7b75c6af4ded7e32ae1d6",
};
const CUDA13_BIN: Asset = Asset {
    file: "llama-b12971-bin-win-cuda-13.5-x64.zip",
    size: 234_761_050,
    sha256: "b206d114385cfbf14ed059cae5a8c40e861dc20f4000ff5e17c70364f65513b9",
};
const CUDA13_RT: Asset = Asset {
    file: "cudart-llama-bin-win-cuda-13.5-x64.zip",
    size: 426_314_199,
    sha256: "c2bf4cc202bfbaaa7a0b75f5082457c3811326947bb216059b72839d844e9cba",
};
const CPU_BIN: Asset = Asset {
    file: "llama-b12971-bin-win-cpu-x64.zip",
    size: 25_598_807,
    sha256: "d9daaf3bbfdcc69f6dfe10ec47f7eb25b5f525d72e12e365f0dcc82dd71ec832",
};
const VULKAN_BIN: Asset = Asset {
    file: "llama-b12971-bin-win-vulkan-x64.zip",
    size: 38_595_282,
    sha256: "de77a84be64432f8c1f8108b8c42bcaedebaad2ad194b1f07ea29669e1823e58",
};

/// Assets that together make one working build (the CUDA runtime zip is unpacked into the same
/// folder as the binaries).
pub fn assets(backend: Backend) -> &'static [Asset] {
    match backend {
        Backend::Cuda12 => &[CUDA12_BIN, CUDA12_RT],
        Backend::Cuda13 => &[CUDA13_BIN, CUDA13_RT],
        Backend::Vulkan => &[VULKAN_BIN],
        Backend::Cpu => &[CPU_BIN],
    }
}

/// Minimum NVIDIA driver major version for each CUDA build (from the prototype's manifest).
const CUDA12_MIN_DRIVER: u32 = 551;
const CUDA13_MIN_DRIVER: u32 = 610;

#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    pub backend: Backend,
    /// Plain-language reasons, shown to the user.
    pub reasons: Vec<String>,
    /// True when a GPU is present but the choice does not use it well.
    pub degraded: bool,
}

/// Picks the build for this PC.
///
/// * NVIDIA with compute capability 12.0 or newer (Blackwell) and driver >= 610: CUDA 13.
/// * NVIDIA with driver >= 551 and compute capability 5.0 or newer: CUDA 12.
/// * Any other GPU, or an NVIDIA card whose driver is too old for CUDA: Vulkan.
/// * No GPU: CPU.
pub fn choose(hw: &HardwareFacts) -> Choice {
    let Some(gpu) = hw.primary_gpu() else {
        return Choice {
            backend: Backend::Cpu,
            reasons: vec!["No graphics card was found, so the model will run on the processor. This works but is slow.".into()],
            degraded: false,
        };
    };
    if gpu.vendor != GpuVendor::Nvidia {
        return Choice {
            backend: Backend::Vulkan,
            reasons: vec![format!("{} is not an NVIDIA card, so the Vulkan build is used.", gpu.name)],
            degraded: false,
        };
    }
    let (cc, drv) = (gpu.compute_capability, gpu.driver_major());
    match (cc, drv) {
        (Some(cc), Some(drv)) if cc >= (12, 0) && drv >= CUDA13_MIN_DRIVER => Choice {
            backend: Backend::Cuda13,
            reasons: vec![format!(
                "{} is a newest-generation NVIDIA card (compute capability {}.{}) and the driver {} supports CUDA 13, which matches it natively.",
                gpu.name, cc.0, cc.1, gpu.driver_version.clone().unwrap_or_default()
            )],
            degraded: false,
        },
        (Some(cc), Some(drv)) if cc >= (5, 0) && drv >= CUDA12_MIN_DRIVER => {
            let mut reasons = vec![format!(
                "{} (compute capability {}.{}) with driver {} runs the CUDA 12 build.",
                gpu.name, cc.0, cc.1, gpu.driver_version.clone().unwrap_or_default()
            )];
            if cc >= (12, 0) {
                reasons.push(format!(
                    "Updating the NVIDIA driver to version {CUDA13_MIN_DRIVER} or newer would allow the CUDA 13 build that matches this card natively."
                ));
            }
            Choice { backend: Backend::Cuda12, reasons, degraded: false }
        }
        _ => Choice {
            backend: Backend::Vulkan,
            reasons: vec![
                format!(
                    "{} is an NVIDIA card, but its driver or compute capability could not be confirmed for CUDA (needs driver {CUDA12_MIN_DRIVER} or newer), so the Vulkan build is used.",
                    gpu.name
                ),
                "Updating the NVIDIA driver usually makes the model run faster.".into(),
            ],
            degraded: true,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::GpuFacts;

    fn nv(cc: Option<(u32, u32)>, drv: Option<&str>) -> HardwareFacts {
        HardwareFacts {
            gpus: vec![GpuFacts {
                name: "Test GPU".into(),
                vendor: GpuVendor::Nvidia,
                vram_total_mib: 16000,
                vram_free_mib: None,
                compute_capability: cc,
                driver_version: drv.map(String::from),
            }],
            ram_total_bytes: 32 << 30,
            ram_free_bytes: None,
        }
    }

    #[test]
    fn blackwell_new_driver_gets_cuda13() {
        assert_eq!(choose(&nv(Some((12, 0)), Some("621.40"))).backend, Backend::Cuda13);
    }

    #[test]
    fn blackwell_old_driver_falls_back_to_cuda12_with_hint() {
        let c = choose(&nv(Some((12, 0)), Some("575.10")));
        assert_eq!(c.backend, Backend::Cuda12);
        assert!(c.reasons.iter().any(|r| r.contains("610")));
    }

    #[test]
    fn ada_gets_cuda12() {
        assert_eq!(choose(&nv(Some((8, 9)), Some("560.94"))).backend, Backend::Cuda12);
    }

    #[test]
    fn too_old_driver_or_unknown_gets_vulkan() {
        assert_eq!(choose(&nv(Some((8, 9)), Some("470.1"))).backend, Backend::Vulkan);
        assert_eq!(choose(&nv(None, None)).backend, Backend::Vulkan);
    }

    #[test]
    fn no_gpu_gets_cpu_and_amd_gets_vulkan() {
        assert_eq!(choose(&HardwareFacts::default()).backend, Backend::Cpu);
        let mut hw = nv(None, None);
        hw.gpus[0].vendor = GpuVendor::Amd;
        assert_eq!(choose(&hw).backend, Backend::Vulkan);
    }

    #[test]
    fn every_backend_has_pinned_assets_with_sha256() {
        for b in [Backend::Cpu, Backend::Vulkan, Backend::Cuda12, Backend::Cuda13] {
            let a = assets(b);
            assert!(!a.is_empty());
            for x in a {
                assert_eq!(x.sha256.len(), 64, "{}", x.file);
                assert!(x.sha256.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
                assert!(x.url().contains("/b12971/"));
            }
        }
    }
}
