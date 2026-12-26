//! Pinned llama.cpp release assets and the rule that picks one for a PC.
//!
//! The pins (URL, size, SHA-256) come from the prototype's `install-manifest.json` for release
//! `b12971` (commit `b9fcf77a4`) on Windows, and from the GitHub API `digest` of the same release
//! on Linux (the `ubuntu-*-x64.tar.gz` files). A downloaded asset is only used when its SHA-256 matches.
//!
//! The Linux CUDA 12 build is the 12.8 archive upstream publishes (there is no 12.4 Linux build):
//! it carries `120a-real`, so — unlike the Windows 12.4 zip — it has Blackwell kernels, and its
//! driver floor is lower. [`compatible_cuda`] and [`runs_through_ptx_jit`] therefore take the host
//! platform into account: the PTX-JIT caveat is a Windows 12.4 fact, not a Linux 12.8 one.

use crate::hardware::{GpuVendor, HardwareFacts};
use crate::platform::HostPlatform;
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

// ---- Linux (ubuntu x64 tar.gz, GitHub API digest of b12971) ------------------------------------
// Each tarball nests its files under one top folder (`llama-b12971/…`, `cudart-…/…`); the installer
// strips that folder and unpacks the runtime into the same folder as the binaries, as on Windows.

const LINUX_CUDA12_BIN: Asset = Asset {
    file: "llama-b12971-bin-ubuntu-cuda-12.8-x64.tar.gz",
    size: 229_752_950,
    sha256: "52d82ecaae1a12e834ed4f409d9017acfc99b7dd00e12da8798425bcca79a20f",
};
const LINUX_CUDA12_RT: Asset = Asset {
    file: "cudart-llama-b12971-bin-ubuntu-cuda-12.8-x64.tar.gz",
    size: 594_379_393,
    sha256: "ddcbe3667ccd92f1d518d4d67d6d5247e5dc5342c0df260bad10db5bd0abe238",
};
const LINUX_CUDA13_BIN: Asset = Asset {
    file: "llama-b12971-bin-ubuntu-cuda-13.5-x64.tar.gz",
    size: 233_663_783,
    sha256: "567516668d98a7d4bc2590d1df0be4cc795414ffebabdb7e88bf5c59d7e89e1a",
};
const LINUX_CUDA13_RT: Asset = Asset {
    file: "cudart-llama-b12971-bin-ubuntu-cuda-13.5-x64.tar.gz",
    size: 444_080_248,
    sha256: "92400f2da22e8cb60f02f1ab6dfdb4ad3915e73832e5ec10eb370297934ad9bb",
};
const LINUX_CPU_BIN: Asset = Asset {
    file: "llama-b12971-bin-ubuntu-x64.tar.gz",
    size: 23_770_820,
    sha256: "2a0c28bcf11fcd21335c6eac7d079e9072e40ca47e05bd67d7908cec28bdc1ab",
};
const LINUX_VULKAN_BIN: Asset = Asset {
    file: "llama-b12971-bin-ubuntu-vulkan-x64.tar.gz",
    size: 36_504_629,
    sha256: "d9de39230b12ccd7b698302b7ff9846c2f0f5f8b72527463b07e067cf1dc44fc",
};

/// The CUDA runtime libraries a Linux CUDA build needs beside its binaries, as the runtime tarball
/// ships them (also the libraries Basalt's Linux build needs; see [`crate::install`]).
pub const LINUX_CUDA13_LIBS: [&str; 3] = ["libcudart.so.13", "libcublas.so.13", "libcublasLt.so.13"];

/// Assets that together make one working build on this platform (the CUDA runtime archive is
/// unpacked into the same folder as the binaries).
pub fn assets(backend: Backend) -> &'static [Asset] {
    assets_for(backend, HostPlatform::host())
}

/// [`assets`] for one platform, so the catalogs of both platforms are testable on either.
pub fn assets_for(backend: Backend, platform: HostPlatform) -> &'static [Asset] {
    match (backend, platform) {
        (Backend::Cuda12, HostPlatform::Linux) => &[LINUX_CUDA12_BIN, LINUX_CUDA12_RT],
        (Backend::Cuda13, HostPlatform::Linux) => &[LINUX_CUDA13_BIN, LINUX_CUDA13_RT],
        (Backend::Vulkan, HostPlatform::Linux) => &[LINUX_VULKAN_BIN],
        (Backend::Cpu, HostPlatform::Linux) => &[LINUX_CPU_BIN],
        (Backend::Cuda12, _) => &[CUDA12_BIN, CUDA12_RT],
        (Backend::Cuda13, _) => &[CUDA13_BIN, CUDA13_RT],
        (Backend::Vulkan, _) => &[VULKAN_BIN],
        (Backend::Cpu, _) => &[CPU_BIN],
        // A HIP or SYCL package belongs to Strata, PolyStrata or Basalt, never to llama.cpp: its own builds are
        // CPU, Vulkan and CUDA only (the Windows ROCm zip is unusable upstream, issue #33039).
        _ => &[],
    }
}

/// Minimum NVIDIA driver for each build, from NVIDIA's CUDA Toolkit release notes (Table 3, "CUDA Toolkit and Minimum
/// Required Driver Version for CUDA Minor Version Compatibility"): CUDA 13.x runs on a driver of 580 or newer, CUDA 12.x
/// on 525 or newer, and the CUDA 12.4 build (12.4 Update 1) on 551.78 or newer on Windows. The old figures here were 551
/// and 610; 610 made every RTX 50 on a 580-to-609 driver fall back to the CUDA 12.4 zip, which has no sm_120 code at all
/// (ggml adds `120a-real` only from CUDA 12.8, `ggml/src/ggml-cuda/CMakeLists.txt`).
const CUDA12_MIN_DRIVER: (u32, u32) = (551, 78);
const CUDA13_MIN_DRIVER: (u32, u32) = (580, 0);
// The 13.5 archive ships PTX only for these targets. Minor-version compatibility does not cover JIT of newer PTX.
const CUDA13_PTX_MIN_DRIVER: (u32, u32) = (620, 0);

/// The CUDA 12 build is 12.4 on Windows (driver floor 551.78, no sm_120 code) and 12.8 on Linux
/// (floor 570, with `120a-real`). The floor therefore depends on the platform.
fn cuda12_min_driver(platform: HostPlatform) -> (u32, u32) {
    match platform {
        HostPlatform::Linux => (570, 0),
        _ => CUDA12_MIN_DRIVER,
    }
}

pub(crate) fn compatible_cuda(backend: Backend, hw: &HardwareFacts) -> bool {
    compatible_cuda_for(backend, hw, HostPlatform::host())
}

pub(crate) fn compatible_cuda_for(backend: Backend, hw: &HardwareFacts, platform: HostPlatform) -> bool {
    let Some(gpu) = hw.primary_gpu().filter(|g| g.vendor == GpuVendor::Nvidia) else { return false };
    let (arch, min) = match backend {
        Backend::Cuda12 => {
            // On Linux the 12.8 archive has Blackwell kernels, so Blackwell is a CUDA 12 card there.
            let blackwell = platform == HostPlatform::Linux && matches!(gpu.compute_capability, Some((10, 3) | (12, 0 | 1)));
            (blackwell || matches!(gpu.compute_capability, Some((5 | 6, _) | (7, 0 | 5) | (8, 0 | 6 | 9) | (9, 0))), cuda12_min_driver(platform))
        }
        Backend::Cuda13 => match gpu.compute_capability {
            Some((7, 5) | (8, 0) | (9, 0)) => (true, CUDA13_PTX_MIN_DRIVER),
            Some((8, 6 | 9) | (10, 3) | (12, 0 | 1)) => (true, CUDA13_MIN_DRIVER),
            _ => return false,
        },
        _ => return false,
    };
    arch && gpu.driver_at_least(min.0, min.1) == Some(true)
}

/// True when a CUDA 12.4 build runs on this card only through the driver's JIT of the PTX the archive ships: it has no
/// sm_120 code (ggml adds `120a-real` only from CUDA 12.8), but its compute_90 PTX is forward compatible, so the driver
/// compiles it for the card at the first load. It runs — slower on that first load and without Blackwell's own kernels —
/// which is why [`choose`] never picks it. Plinth only uses such a build when the person already has it installed or
/// linked, and says so ([`ptx_jit_warning`]).
///
/// The driver has to be one the CUDA 12.4 runtime supports (551.78 or newer): an older driver cannot start it at all,
/// and then there is nothing to warn about.
pub fn runs_through_ptx_jit(backend: Backend, hw: &HardwareFacts) -> bool {
    runs_through_ptx_jit_for(backend, hw, HostPlatform::host())
}

/// [`runs_through_ptx_jit`] for one platform: only the Windows 12.4 zip lacks sm_120 code; the Linux
/// 12.8 archive has it, so nothing runs through the JIT there.
pub fn runs_through_ptx_jit_for(backend: Backend, hw: &HardwareFacts, platform: HostPlatform) -> bool {
    if backend != Backend::Cuda12 || platform == HostPlatform::Linux {
        return false;
    }
    let Some(gpu) = hw.primary_gpu().filter(|g| g.vendor == GpuVendor::Nvidia) else { return false };
    matches!(gpu.compute_capability, Some((10, 3) | (12, 0 | 1))) && gpu.driver_at_least(CUDA12_MIN_DRIVER.0, CUDA12_MIN_DRIVER.1) == Some(true)
}

/// The coded warning for a build that runs only through the JIT (see [`runs_through_ptx_jit`]); `None` when it runs with
/// kernels of its own. `version` names the build, as the card does.
pub fn ptx_jit_warning(version: &str, backend: Backend, hw: &HardwareFacts) -> Option<plinth_core::msg::Coded> {
    runs_through_ptx_jit(backend, hw).then(|| plinth_core::msg::Coded::new(plinth_core::msg::Code::EngineBuildPtxJit).with("version", version))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    pub backend: Backend,
    /// Plain-language reasons, shown to the user.
    pub reasons: Vec<String>,
    /// True when a GPU is present but the choice does not use it well.
    pub degraded: bool,
}

/// Picks the build for this PC, on this platform.
pub fn choose(hw: &HardwareFacts) -> Choice {
    choose_for(hw, HostPlatform::host())
}

/// [`choose`] for one platform, so both catalogs are testable on either.
///
/// * **Blackwell (compute capability 12.x)** and a driver of 580 or newer: CUDA 13, the only Windows build with sm_120
///   code. With an older driver: **Vulkan** on Windows (the Windows 12.4 zip has no code for it) — on Linux the 12.8
///   archive does, so a driver of 570 or newer gets CUDA 12 there.
/// * **Turing to Ada**: CUDA 13 on a suitable driver (R620 for PTX-only targets, R580 for native code), else CUDA 12,
///   else Vulkan.
/// * **Pascal and Volta** (6.x, 7.0): CUDA 12 only — CUDA 13 dropped them.
/// * **Any other graphics card** (AMD, Intel, an unknown part): Vulkan. The Windows ROCm zip is broken upstream (it
///   ships without rocBLAS/hipBLASLt, issue #33039) and the SYCL zip carries no oneAPI runtime, so neither is offered.
/// * **No graphics card**: CPU.
pub fn choose_for(hw: &HardwareFacts, platform: HostPlatform) -> Choice {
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
            reasons: vec![format!(
                "{} is not an NVIDIA card, so the Vulkan build is used (a ROCm or SYCL build is not installed by Plinth).",
                gpu.name
            )],
            degraded: false,
        };
    }
    let (cc, drv) = (gpu.compute_capability, gpu.driver_version.clone().unwrap_or_default());
    let cuda12_min = cuda12_min_driver(platform);
    let at_least = |d: (u32, u32)| gpu.driver_at_least(d.0, d.1).unwrap_or(false);
    let cuda13 = || Choice {
        backend: Backend::Cuda13,
        reasons: vec![format!("{} (compute capability {}.{}) with driver {drv} runs the CUDA 13 build.", gpu.name, cc.map_or(0, |c| c.0), cc.map_or(0, |c| c.1))],
        degraded: false,
    };
    match cc {
        // Blackwell: sm_120 code exists only in the CUDA 13 build, so the catalog never picks the CUDA 12.4 zip here; a
        // person who already has it still runs it through the driver's JIT of its PTX (see `runs_through_ptx_jit`).
        Some(cc @ ((10, 3) | (12, 0 | 1))) => {
            if compatible_cuda_for(Backend::Cuda13, hw, platform) {
                return cuda13();
            }
            // Linux: the CUDA 12.8 archive has sm_120 code, so a driver that is too old for CUDA 13 still gets CUDA.
            if platform == HostPlatform::Linux && compatible_cuda_for(Backend::Cuda12, hw, platform) {
                return Choice {
                    backend: Backend::Cuda12,
                    reasons: vec![
                        format!("{} (compute capability {}.{}) with driver {drv} runs the CUDA 12.8 build, which has code for this card.", gpu.name, cc.0, cc.1),
                        format!("Updating the NVIDIA driver to version {} or newer would allow the CUDA 13 build, which is faster.", CUDA13_MIN_DRIVER.0),
                    ],
                    degraded: false,
                };
            }
            Choice {
                backend: Backend::Vulkan,
                reasons: vec![
                    format!(
                        "{} is a Blackwell card (compute capability {}.{}) and the driver is {drv}. The CUDA 13 build needs driver {}.{}. or newer, and the CUDA 12 build has no code for this card, so the Vulkan build is used.",
                        gpu.name, cc.0, cc.1, CUDA13_MIN_DRIVER.0, CUDA13_MIN_DRIVER.1
                    ),
                    format!("Updating the NVIDIA driver to version {} or newer would allow the CUDA 13 build, which is faster.", CUDA13_MIN_DRIVER.0),
                ],
                degraded: true,
            }
        }
        // Turing through Ada: both CUDA builds carry code for these cards; CUDA 13 is the newer one.
        Some(cc @ ((7, 5) | (8, 0 | 6 | 9) | (9, 0))) => {
            if compatible_cuda_for(Backend::Cuda13, hw, platform) {
                return cuda13();
            }
            if at_least(cuda12_min) {
                return Choice {
                    backend: Backend::Cuda12,
                    reasons: vec![
                        format!("{} (compute capability {}.{}) with driver {drv} runs the CUDA 12 build.", gpu.name, cc.0, cc.1),
                        format!("The CUDA 13.5 build may need a newer NVIDIA driver to run on {}.", gpu.name),
                    ],
                    degraded: false,
                };
            }
            Choice {
                backend: Backend::Vulkan,
                reasons: vec![
                    format!(
                        "{} is an NVIDIA card, but the driver is {drv}. The CUDA builds need driver {}.{}. or newer, so the Vulkan build is used.",
                        gpu.name, cuda12_min.0, cuda12_min.1
                    ),
                    "Updating the NVIDIA driver usually makes the model run faster.".into(),
                ],
                degraded: true,
            }
        }
        // Pascal and Volta: CUDA 13 cannot compile for them, so the CUDA 12 build is the only one with kernels.
        Some(cc @ ((5 | 6, _) | (7, 0))) => {
            if at_least(cuda12_min) {
                return Choice {
                    backend: Backend::Cuda12,
                    reasons: vec![format!("{} (compute capability {}.{}) is an older NVIDIA card, and the CUDA 12 build is the one with kernels for it.", gpu.name, cc.0, cc.1)],
                    degraded: false,
                };
            }
            Choice {
                backend: Backend::Vulkan,
                reasons: vec![format!("{} (compute capability {}.{}) has driver {drv}; the CUDA 12 build needs {}.{}. or newer, so the Vulkan build is used.", gpu.name, cc.0, cc.1, cuda12_min.0, cuda12_min.1)],
                degraded: true,
            }
        }
        _ => Choice {
            backend: Backend::Vulkan,
            reasons: vec![
                format!("{} has an unknown or unmatched CUDA target for Plinth’s {} builds, so the Vulkan build is used.", gpu.name, platform.word()),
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
                uuid: None,
            }],
            ram_total_bytes: 32 << 30,
            ram_free_bytes: None,
        }
    }

    // The Windows catalog is pinned explicitly so these tests mean the same on a Linux runner.
    fn win(hw: &HardwareFacts) -> Choice {
        choose_for(hw, HostPlatform::Windows)
    }

    #[test]
    fn blackwell_new_driver_gets_cuda13() {
        assert_eq!(win(&nv(Some((12, 0)), Some("621.40"))).backend, Backend::Cuda13);
    }

    #[test]
    fn blackwell_with_an_old_driver_takes_vulkan_and_never_cuda_12() {
        // the CUDA 12.4 zip has no sm_120 code (ggml adds `120a-real` only from CUDA 12.8), so the catalog does not offer it here
        let c = win(&nv(Some((12, 0)), Some("575.10")));
        assert_eq!(c.backend, Backend::Vulkan);
        assert!(c.degraded);
        assert!(c.reasons.iter().any(|r| r.contains("580") && r.contains("no code for this card")), "{:?}", c.reasons);
        // a driver of 580 is enough for CUDA 13 under minor version compatibility
        assert_eq!(win(&nv(Some((12, 0)), Some("580.00"))).backend, Backend::Cuda13);
    }

    #[test]
    fn an_installed_cuda12_build_runs_on_blackwell_through_ptx_jit_but_is_never_picked() {
        let hw = nv(Some((12, 0)), Some("621.40"));
        assert!(runs_through_ptx_jit_for(Backend::Cuda12, &hw, HostPlatform::Windows), "the 12.4 zip's PTX is JIT-compiled for sm_120");
        assert_eq!(win(&hw).backend, Backend::Cuda13, "the catalog still picks CUDA 13, never the 12.4 zip");
        assert!(ptx_jit_warning("b12971", Backend::Cuda12, &hw).is_some() || cfg!(not(windows)), "the warning is a Windows 12.4 fact");
        assert!(!runs_through_ptx_jit_for(Backend::Cuda13, &hw, HostPlatform::Windows));
        // cards the 12.4 zip has kernels for need no JIT; the CUDA 13 build is never the one that runs this way
        assert!(!runs_through_ptx_jit_for(Backend::Cuda12, &nv(Some((8, 9)), Some("560.94")), HostPlatform::Windows));
        // a driver the 12.4 runtime does not support cannot start it at all
        assert!(!runs_through_ptx_jit_for(Backend::Cuda12, &nv(Some((12, 0)), Some("470.1")), HostPlatform::Windows));
        let mut amd = hw.clone();
        amd.gpus[0].vendor = GpuVendor::Amd;
        assert!(!runs_through_ptx_jit_for(Backend::Cuda12, &amd, HostPlatform::Windows));
    }

    #[test]
    fn ada_gets_cuda12() {
        assert_eq!(win(&nv(Some((8, 9)), Some("560.94"))).backend, Backend::Cuda12);
    }

    #[test]
    fn turing_uses_cuda12_until_the_driver_can_jit_cuda135_ptx() {
        assert_eq!(win(&nv(Some((7, 5)), Some("580.65"))).backend, Backend::Cuda12);
        assert_eq!(win(&nv(Some((7, 5)), Some("621.40"))).backend, Backend::Cuda13);
        assert_eq!(win(&nv(Some((10, 0)), Some("621.40"))).backend, Backend::Vulkan);
    }

    #[test]
    fn too_old_driver_or_unknown_gets_vulkan() {
        assert_eq!(win(&nv(Some((8, 9)), Some("470.1"))).backend, Backend::Vulkan);
        assert_eq!(win(&nv(None, None)).backend, Backend::Vulkan);
    }

    #[test]
    fn no_gpu_gets_cpu_and_amd_gets_vulkan() {
        assert_eq!(win(&HardwareFacts::default()).backend, Backend::Cpu);
        let mut hw = nv(None, None);
        hw.gpus[0].vendor = GpuVendor::Amd;
        assert_eq!(win(&hw).backend, Backend::Vulkan);
    }

    #[test]
    fn linux_blackwell_with_a_570_driver_gets_cuda128_and_never_the_jit_caveat() {
        // the Linux CUDA 12 archive is 12.8, which has sm_120 code: 575 is enough there
        let hw = nv(Some((12, 0)), Some("575.10"));
        let c = choose_for(&hw, HostPlatform::Linux);
        assert_eq!(c.backend, Backend::Cuda12, "{:?}", c.reasons);
        assert!(!c.degraded);
        assert!(compatible_cuda_for(Backend::Cuda12, &hw, HostPlatform::Linux));
        assert!(!compatible_cuda_for(Backend::Cuda12, &hw, HostPlatform::Windows), "the Windows 12.4 zip has no sm_120 code");
        assert!(!runs_through_ptx_jit_for(Backend::Cuda12, &hw, HostPlatform::Linux), "12.8 runs with kernels of its own");
        // below the 12.8 floor (570) and below CUDA 13's (580): Vulkan, degraded
        let old = nv(Some((12, 0)), Some("560.94"));
        let c = choose_for(&old, HostPlatform::Linux);
        assert_eq!(c.backend, Backend::Vulkan);
        assert!(c.degraded);
        // a new driver still prefers CUDA 13 on Linux
        assert_eq!(choose_for(&nv(Some((12, 0)), Some("621.40")), HostPlatform::Linux).backend, Backend::Cuda13);
    }

    #[test]
    fn every_backend_has_pinned_assets_with_sha256() {
        for platform in [HostPlatform::Windows, HostPlatform::Linux] {
            for b in [Backend::Cpu, Backend::Vulkan, Backend::Cuda12, Backend::Cuda13] {
                let a = assets_for(b, platform);
                assert!(!a.is_empty(), "{platform:?} {b:?}");
                for x in a {
                    assert_eq!(x.sha256.len(), 64, "{}", x.file);
                    assert!(x.sha256.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
                    assert!(x.url().contains("/b12971/"));
                    match platform {
                        HostPlatform::Linux => assert!(x.file.ends_with(".tar.gz") && x.file.contains("ubuntu"), "{} ({platform:?})", x.file),
                        _ => assert!(x.file.ends_with(".zip") && x.file.contains("-win-"), "{} ({platform:?})", x.file),
                    }
                }
            }
            // a HIP or SYCL backend is never a llama.cpp package on either platform
            assert!(assets_for(Backend::HipRdna3, platform).is_empty());
            assert!(assets_for(Backend::Sycl, platform).is_empty());
        }
    }
}
