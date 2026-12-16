//! The pinned files Plinth downloads to install Strata, PolyStrata and Basalt, and where they come
//! from. Every asset has an exact size and SHA-256; nothing is accepted on a name alone.
//!
//! URL order comes from [`crate::mirrors::EngineMirrors`]: every configured mirror first (the
//! shipped default is `https://gh-proxy.com`, the one `settings.json` carries), then the official
//! URL last. Every host an asset comes from takes part — `github.com`, `codeload.github.com`,
//! `raw.githubusercontent.com` and `developer.download.nvidia.com` — because a mainland network
//! reaches none of them without one. A mirror is only a byte carrier: bytes that do not match the
//! pinned size and SHA-256 are thrown away and the next URL is tried.

use std::sync::OnceLock;
use std::time::Duration;

use plinth_runtime::download::remote::{head_url, HeadInfo, HttpConfig};
use serde::Serialize;

use crate::error::Result;
use crate::mirrors::EngineMirrors;
use crate::platform::HostPlatform;
use crate::types::Backend;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Asset {
    /// File name as downloaded.
    pub name: &'static str,
    /// The official URL.
    pub url: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

impl Asset {
    /// The URLs in the order they are tried: every mirror of `mirrors`, the official URL last.
    pub fn urls(&self, mirrors: &EngineMirrors) -> Vec<String> {
        mirrors.candidates(self.url)
    }
}

// ---- Strata --------------------------------------------------------------------------------

/// The Strata engine folder (strata-q4-lite.exe, strata.exe, CUDA 13 DLLs). Flat tar.gz.
pub const STRATA_ENGINE_CUDA13: Asset = Asset {
    name: "strata-q4-lite-0.1.77-windows-x86_64-cuda-cuda13.tar.gz",
    url: "https://github.com/Niko1221/Strata/releases/download/v0.2.29/strata-q4-lite-0.1.77-windows-x86_64-cuda-cuda13.tar.gz",
    size: 694_765_674,
    sha256: "01fadbf3d2e33d00c9a1be936c80a99563525a59e82b1d6fd6141341fc52b808",
};

/// The CUDA 12 package: Pascal and Volta (CUDA 13 cannot compile for them) and any NVIDIA card on a driver older
/// than 580. Its own `min_driver` in the feed is Windows 576.02, which is CUDA 12.9 GA's Windows number.
pub const STRATA_ENGINE_CUDA12: Asset = Asset {
    name: "strata-q4-lite-0.1.77-windows-x86_64-cuda-cuda12.tar.gz",
    url: "https://github.com/Niko1221/Strata/releases/download/v0.2.29/strata-q4-lite-0.1.77-windows-x86_64-cuda-cuda12.tar.gz",
    size: 1_165_028_368,
    sha256: "7960a610a567d6cc3c3c14e5ca88edac75b2de9f51f4d9be1f95165d7638db8a",
};

/// The Windows packages of Strata's `q4_lite` shape (the Qwen4 engine), one per card family. Names, sizes and SHA-256
/// are the ones the signed `strata-feed.json` of release v0.2.29 publishes for each platform/backend/variant; the CUDA 12
/// package too. v0.2.29 ships no HIP and no SYCL package: the AMD engines stay at v0.2.28's 0.1.76 (the picture reader is
/// off on an AMD card there too, by upstream's own rule: it pushed experts off an RX 7900 XT), and the SYCL package is the
/// one v0.2.27 published, which the feed still points at for Windows Intel.
///
/// The CUDA 13 package is the build Plinth has verified; the others have been downloaded and checked here but not run
/// on their cards (this PC has an RTX 5070 Ti). Their `engine-component.json` is checked after unpacking exactly as the
/// CUDA 13 one is.
pub const STRATA_ENGINE_HIP_RDNA2: Asset = Asset {
    name: "strata-q4-lite-0.1.76-windows-x86_64-hip-rdna2.tar.gz",
    url: "https://github.com/Niko1221/Strata/releases/download/v0.2.28/strata-q4-lite-0.1.76-windows-x86_64-hip-rdna2.tar.gz",
    size: 181_377_425,
    sha256: "d9cc8a357dc4edc3b6dc9d64b4cf82947990cad6e2b888da1bb60c8f7e4bb205",
};

pub const STRATA_ENGINE_HIP_RDNA3: Asset = Asset {
    name: "strata-q4-lite-0.1.76-windows-x86_64-hip-rdna3.tar.gz",
    url: "https://github.com/Niko1221/Strata/releases/download/v0.2.28/strata-q4-lite-0.1.76-windows-x86_64-hip-rdna3.tar.gz",
    size: 246_494_233,
    sha256: "404c3519b62cfdbc825f2e385821ae15d0f2375828128fcd136689c6bac1eef8",
};

/// Strata calls the RDNA 4 package `rx9070`: gfx1200 and gfx1201, the RX 9000 cards and the Radeon AI PRO R9700.
pub const STRATA_ENGINE_HIP_RDNA4: Asset = Asset {
    name: "strata-q4-lite-0.1.76-windows-x86_64-hip-rx9070.tar.gz",
    url: "https://github.com/Niko1221/Strata/releases/download/v0.2.28/strata-q4-lite-0.1.76-windows-x86_64-hip-rx9070.tar.gz",
    size: 549_324_822,
    sha256: "5adab7e4dbaf178cff8f01e267ba5bc23df090d2719b02a80941081e711dd214",
};

/// Intel Arc on SYCL. Strata's capability table calls the Windows Intel package "package present, untested": Plinth
/// offers it, says so, and the engine decides.
pub const STRATA_ENGINE_SYCL: Asset = Asset {
    name: "strata-q4-lite-0.1.74-windows-x86_64-sycl.tar.gz",
    url: "https://github.com/Niko1221/Strata/releases/download/v0.2.27/strata-q4-lite-0.1.74-windows-x86_64-sycl.tar.gz",
    size: 49_155_529,
    sha256: "b823e518d0bb9fc8d43ddf9e453036146b7aa3ef18205f92ab420661237b563a",
};

/// One package of an engine: the variant, the engine version inside the archive, and the pinned file.
#[derive(Debug, Clone, Copy)]
pub struct Package {
    pub backend: Backend,
    /// The engine version the archive carries (`engine-component.json` for Strata, `BUILD.json` for PolyStrata). The
    /// installed folder is named from the archive's own answer; this is what a recommendation asks for.
    pub version: &'static str,
    pub asset: Asset,
}

/// Every Windows package Plinth installs for Strata, one per card family. [`crate::strata`]'s gate lists the same set;
/// a package here that the gate does not offer is never installed, and the gate never offers one that is not here.
pub const STRATA_PACKAGES: &[Package] = &[
    Package { backend: Backend::Cuda13, version: "0.1.77", asset: STRATA_ENGINE_CUDA13 },
    Package { backend: Backend::Cuda12, version: "0.1.77", asset: STRATA_ENGINE_CUDA12 },
    Package { backend: Backend::HipRdna2, version: "0.1.76", asset: STRATA_ENGINE_HIP_RDNA2 },
    Package { backend: Backend::HipRdna3, version: "0.1.76", asset: STRATA_ENGINE_HIP_RDNA3 },
    Package { backend: Backend::HipRdna4, version: "0.1.76", asset: STRATA_ENGINE_HIP_RDNA4 },
    Package { backend: Backend::Sycl, version: "0.1.74", asset: STRATA_ENGINE_SYCL },
];

pub fn strata_package(backend: Backend) -> Option<Package> {
    strata_package_for(backend, HostPlatform::host())
}

/// [`strata_package`] for one platform.
pub fn strata_package_for(backend: Backend, platform: HostPlatform) -> Option<Package> {
    strata_packages_for(platform).iter().copied().find(|p| p.backend == backend)
}

pub fn strata_packages_for(platform: HostPlatform) -> &'static [Package] {
    match platform {
        HostPlatform::Linux => STRATA_LINUX_PACKAGES,
        _ => STRATA_PACKAGES,
    }
}

/// The version a recommendation of this variant asks for, on this platform.
pub fn strata_engine_version(backend: Backend) -> Option<&'static str> {
    strata_engine_version_for(backend, HostPlatform::host())
}

pub fn strata_engine_version_for(backend: Backend, platform: HostPlatform) -> Option<&'static str> {
    strata_package_for(backend, platform).map(|p| p.version)
}

/// The Linux CUDA 13 package of the same release: extensionless executables (`strata-q4-lite`,
/// `strata`, `strata-vision`) and the CUDA 13 `.so`s beside them, flat tar.gz. Its feed
/// `min_driver` for linux-x86_64 is 580.65 (the Windows package's is 580 in Plinth's gate).
pub const STRATA_ENGINE_LINUX_CUDA13: Asset = Asset {
    name: "strata-q4-lite-0.1.77-linux-x86_64-cuda-cuda13.tar.gz",
    url: "https://github.com/Niko1221/Strata/releases/download/v0.2.29/strata-q4-lite-0.1.77-linux-x86_64-cuda-cuda13.tar.gz",
    size: 717_974_995,
    sha256: "d158125045a892f4e403f633b00c272c32ff5de99dbc5c36f4581b9a098c7c41",
};

/// The Linux CUDA 12 package (feed `min_driver` 575.51 for linux-x86_64).
pub const STRATA_ENGINE_LINUX_CUDA12: Asset = Asset {
    name: "strata-q4-lite-0.1.77-linux-x86_64-cuda-cuda12.tar.gz",
    url: "https://github.com/Niko1221/Strata/releases/download/v0.2.29/strata-q4-lite-0.1.77-linux-x86_64-cuda-cuda12.tar.gz",
    size: 1_192_429_244,
    sha256: "e6e77574c29c99a69d4c3997058c7fbc15a4db94b6bdb4de3403d03264f9104c",
};

/// Linux HIP packages: the v0.2.28 builds the v0.2.29 feed points at, same as Windows HIP. Each bundles its ROCm runtime.
pub const STRATA_ENGINE_LINUX_HIP_RDNA2: Asset = Asset {
    name: "strata-q4-lite-0.1.76-linux-x86_64-hip-rx6000.tar.gz",
    url: "https://github.com/Niko1221/Strata/releases/download/v0.2.28/strata-q4-lite-0.1.76-linux-x86_64-hip-rx6000.tar.gz",
    size: 206_849_227,
    sha256: "e0eb06707afa3e53d820d7a266285c9e3a2a396f201eb09db9539defb587cea6",
};

pub const STRATA_ENGINE_LINUX_HIP_RDNA3: Asset = Asset {
    name: "strata-q4-lite-0.1.76-linux-x86_64-hip-rx7900.tar.gz",
    url: "https://github.com/Niko1221/Strata/releases/download/v0.2.28/strata-q4-lite-0.1.76-linux-x86_64-hip-rx7900.tar.gz",
    size: 222_300_287,
    sha256: "ea4cbcc9255c7a905fc7287236ae31ed2946bfc5081fe0283944bc31c72f9c8d",
};

pub const STRATA_ENGINE_LINUX_HIP_RDNA4: Asset = Asset {
    name: "strata-q4-lite-0.1.76-linux-x86_64-hip-rx9070.tar.gz",
    url: "https://github.com/Niko1221/Strata/releases/download/v0.2.28/strata-q4-lite-0.1.76-linux-x86_64-hip-rx9070.tar.gz",
    size: 388_208_424,
    sha256: "463d8be00ac14ee0d17555056a0d8e3f8f990d99d084aafc7458fbaf4b2d8cda",
};

/// Strix Halo (gfx1151); Windows folds it into RDNA 3.
pub const STRATA_ENGINE_LINUX_HIP_HALO: Asset = Asset {
    name: "strata-q4-lite-0.1.76-linux-x86_64-hip-halo.tar.gz",
    url: "https://github.com/Niko1221/Strata/releases/download/v0.2.28/strata-q4-lite-0.1.76-linux-x86_64-hip-halo.tar.gz",
    size: 202_812_936,
    sha256: "15a72613dab8e0f1fc2f5d87419933feb55c82fe94e4f101ad9dd0f98f7d4255",
};

pub const STRATA_LINUX_PACKAGES: &[Package] = &[
    Package { backend: Backend::Cuda13, version: "0.1.77", asset: STRATA_ENGINE_LINUX_CUDA13 },
    Package { backend: Backend::Cuda12, version: "0.1.77", asset: STRATA_ENGINE_LINUX_CUDA12 },
    Package { backend: Backend::HipRdna2, version: "0.1.76", asset: STRATA_ENGINE_LINUX_HIP_RDNA2 },
    Package { backend: Backend::HipRdna3, version: "0.1.76", asset: STRATA_ENGINE_LINUX_HIP_RDNA3 },
    Package { backend: Backend::HipRdna4, version: "0.1.76", asset: STRATA_ENGINE_LINUX_HIP_RDNA4 },
    Package { backend: Backend::HipIgpu, version: "0.1.76", asset: STRATA_ENGINE_LINUX_HIP_HALO },
];

/// The Linux control bundle (embedded CPython 3.12 and the tools; `python/bin/python`).
pub const STRATA_CONTROL_LINUX: Asset = Asset {
    name: "strata-control-0.1.77-linux-x86_64.tar.gz",
    url: "https://github.com/Niko1221/Strata/releases/download/v0.2.29/strata-control-0.1.77-linux-x86_64.tar.gz",
    size: 96_666_553,
    sha256: "211d41214fe31399e2e84acf320ce56c974bf5eb5c000853a5e55165f6c9bc82",
};

/// Embedded CPython 3.12 with numpy, plus the control server and the conversion tools.
pub const STRATA_CONTROL: Asset = Asset {
    name: "strata-control-0.1.77-windows-x86_64.zip",
    url: "https://github.com/Niko1221/Strata/releases/download/v0.2.29/strata-control-0.1.77-windows-x86_64.zip",
    size: 63_651_130,
    sha256: "3326137c8e8a575a9fba5e82ba214d36337b2c662e208d807297f619120aab12",
};

/// The one tool the control bundle lacks; pinned to a Strata commit.
pub const STRATA_MAKE_PROFILE: Asset = Asset {
    name: "make_profile.py",
    url: "https://raw.githubusercontent.com/Niko1221/Strata/f60fcb314f0e6e58f0609fbcd1b1e83eb263e800/terminal/tools/make_profile.py",
    size: 6_610,
    sha256: "01b05a405e6791f7590bb20f9d660bb59cd55cd3ba25190eb377f424b10dce93",
};

// ---- PolyStrata ----------------------------------------------------------------------------

pub const POLY_ENGINE: Asset = Asset {
    name: "strata-poly-windows-x64-7c16e2d38bef8f3b.zip",
    url: "https://github.com/simplexai-labs/PolyStrata/releases/download/v0.2.20-poly.12/strata-poly-windows-x64-7c16e2d38bef8f3b.zip",
    size: 91_904_813,
    sha256: "6d48242b2ca251f280530652bbd434c41aba64530e72db07faa653bbf57d762c",
};

/// The Windows HIP packages of PolyStrata v0.2.20-poly.12: RDNA 1 to 4 and an integrated one. Every archive is under
/// 1 GB, and each carries its own `rocm/bin` runtime (see `BUILD.json`'s `lib_dirs`), which the adapter puts on the
/// engine's `PATH`. Their `strata-poly.exe` differs per family (the kernels are compiled per `gfx` target), so each
/// one's size and SHA-256 is pinned in [`crate::polystrata`].
pub const POLY_ENGINE_HIP_RDNA1: Asset = Asset {
    name: "strata-poly-windows-x64-hip-rdna1-12b1aa6eb62bc3af.zip",
    url: "https://github.com/simplexai-labs/PolyStrata/releases/download/v0.2.20-poly.12/strata-poly-windows-x64-hip-rdna1-12b1aa6eb62bc3af.zip",
    size: 137_588_182,
    sha256: "cb9c41b99e6fc11bbbb416d70cdd9429c36fb13a3378694f28aefe4bd25d02a3",
};
pub const POLY_ENGINE_HIP_RDNA2: Asset = Asset {
    name: "strata-poly-windows-x64-hip-rdna2-12b1aa6eb62bc3af.zip",
    url: "https://github.com/simplexai-labs/PolyStrata/releases/download/v0.2.20-poly.12/strata-poly-windows-x64-hip-rdna2-12b1aa6eb62bc3af.zip",
    size: 162_158_944,
    sha256: "c5d6e7feb6fab02b01083e11cdee4c2bb72ab44a012971a5ad0d37e166119991",
};
pub const POLY_ENGINE_HIP_RDNA3: Asset = Asset {
    name: "strata-poly-windows-x64-hip-rdna3-12b1aa6eb62bc3af.zip",
    url: "https://github.com/simplexai-labs/PolyStrata/releases/download/v0.2.20-poly.12/strata-poly-windows-x64-hip-rdna3-12b1aa6eb62bc3af.zip",
    size: 208_324_215,
    sha256: "497b698610183b48891c6c87dcd83b11496c27346ece475fc66cd9c0d80b76d9",
};
pub const POLY_ENGINE_HIP_RDNA4: Asset = Asset {
    name: "strata-poly-windows-x64-hip-rdna4-12b1aa6eb62bc3af.zip",
    url: "https://github.com/simplexai-labs/PolyStrata/releases/download/v0.2.20-poly.12/strata-poly-windows-x64-hip-rdna4-12b1aa6eb62bc3af.zip",
    size: 532_068_874,
    sha256: "b944ba33efc596f85d66f82255d37f38bb9d676ce5c05b5fec065d3164faea40",
};
pub const POLY_ENGINE_HIP_IGPU: Asset = Asset {
    name: "strata-poly-windows-x64-hip-igpu-12b1aa6eb62bc3af.zip",
    url: "https://github.com/simplexai-labs/PolyStrata/releases/download/v0.2.20-poly.12/strata-poly-windows-x64-hip-igpu-12b1aa6eb62bc3af.zip",
    size: 152_978_509,
    sha256: "4559f5274793ae042a860bffa7ce9161c6496b096e0f66b2a43ddd9a9b8523e1",
};

/// Every Windows package Plinth installs for PolyStrata.
pub const POLY_PACKAGES: &[Package] = &[
    Package { backend: Backend::Cuda13, version: "0.1.66", asset: POLY_ENGINE },
    Package { backend: Backend::HipRdna1, version: "0.1.66", asset: POLY_ENGINE_HIP_RDNA1 },
    Package { backend: Backend::HipRdna2, version: "0.1.66", asset: POLY_ENGINE_HIP_RDNA2 },
    Package { backend: Backend::HipRdna3, version: "0.1.66", asset: POLY_ENGINE_HIP_RDNA3 },
    Package { backend: Backend::HipRdna4, version: "0.1.66", asset: POLY_ENGINE_HIP_RDNA4 },
    Package { backend: Backend::HipIgpu, version: "0.1.66", asset: POLY_ENGINE_HIP_IGPU },
];

pub fn poly_package(backend: Backend) -> Option<Package> {
    poly_package_for(backend, HostPlatform::host())
}

/// [`poly_package`] for one platform. Linux offers the CUDA 13 x64 package only (the same pinned
/// `0.1.66` of `v0.2.20-poly.12`): the Linux HIP tarballs are not offered.
pub fn poly_package_for(backend: Backend, platform: HostPlatform) -> Option<Package> {
    match platform {
        HostPlatform::Linux => match backend {
            Backend::Cuda13 => Some(Package { backend, version: "0.1.66", asset: POLY_ENGINE_LINUX }),
            _ => None,
        },
        _ => POLY_PACKAGES.iter().copied().find(|p| p.backend == backend),
    }
}

pub fn poly_engine_version(backend: Backend) -> Option<&'static str> {
    poly_engine_version_for(backend, HostPlatform::host())
}

pub fn poly_engine_version_for(backend: Backend, platform: HostPlatform) -> Option<&'static str> {
    poly_package_for(backend, platform).map(|p| p.version)
}

/// The Linux CUDA 13 package of the same release: flat tar.gz holding `strata-poly`,
/// `strata-vision` and `BUILD.json` (`platform: linux-x64`). It ships no CUDA libraries — its
/// `strata-poly` needs `libcublas.so.13`/`libcudart.so.13` beside it (Plinth installs the CUDA
/// 13 libraries component next to it, as on Windows).
pub const POLY_ENGINE_LINUX: Asset = Asset {
    name: "strata-poly-linux-x64-cuda13-7c16e2d38bef8f3b.tar.gz",
    url: "https://github.com/simplexai-labs/PolyStrata/releases/download/v0.2.20-poly.12/strata-poly-linux-x64-cuda13-7c16e2d38bef8f3b.tar.gz",
    size: 92_154_259,
    sha256: "ab51d2677c1d518257a7ab624649d1370028f5e951fb27f3da0eebd3a3189e74",
};

pub const POLY_CONTROL_COMMIT: &str = "461eeedf3863208539302fe731624cfc2dbfd16e";

/// The PolyStrata source of the release the engine pin comes from (`v0.2.20-poly.12`): the control server, the
/// tokenizer and the tools that drive `strata-poly.exe`. The engine and the control package are bumped together,
/// because the release notes of `poly.12` describe the server and the engine as one pair.
pub const POLY_CONTROL: Asset = Asset {
    name: "polystrata-control-461eeedf3863208539302fe731624cfc2dbfd16e.zip",
    url: "https://codeload.github.com/simplexai-labs/PolyStrata/zip/461eeedf3863208539302fe731624cfc2dbfd16e",
    size: 58_791_425,
    sha256: "832538d8f8a5716c7d7e37bcc245e351c135cce98b5b186f78bede6712a12d52",
};

/// CUDA 13.0 runtime pieces PolyStrata's engine needs next to its executable.
pub const CUDART_13_0: Asset = Asset {
    name: "cuda_cudart-windows-x86_64-13.0.96-archive.zip",
    url: "https://developer.download.nvidia.com/compute/cuda/redist/cuda_cudart/windows-x86_64/cuda_cudart-windows-x86_64-13.0.96-archive.zip",
    size: 2_873_447,
    sha256: "a2ed875f9997aa24904fb70cc9db3acd9308433cde99bc8e63ec1271c9da31b4",
};

pub const CUBLAS_13_1: Asset = Asset {
    name: "libcublas-windows-x86_64-13.1.0.3-archive.zip",
    url: "https://developer.download.nvidia.com/compute/cuda/redist/libcublas/windows-x86_64/libcublas-windows-x86_64-13.1.0.3-archive.zip",
    size: 403_672_823,
    sha256: "4ac4847bbe4f7709b244956fcfc32197a2954ee70b155cb67eebd9ee26f7e339",
};

// ---- Basalt --------------------------------------------------------------------------------

pub const BASALT_SOURCE_COMMIT: &str = "5772b8e84038064f86d54643faea5e9a91197cc3";

/// Basalt PR #1258 head (v0.6.2): the serve tree, the converter and the model profile.
pub const BASALT_SOURCE: Asset = Asset {
    name: "basalt-5772b8e84038064f86d54643faea5e9a91197cc3.zip",
    url: "https://codeload.github.com/jesdga95/basalt/zip/5772b8e84038064f86d54643faea5e9a91197cc3",
    size: 9_013_350,
    sha256: "5387794b8acd68fd962b50b6214e280fd32dc5679e8f1b9f1975cdf953d6f771",
};

/// Basalt v0.7.1 (tag): the official converter (	ools/convert) and the tools it imports. The release zip carries no converter.
pub const BASALT_SOURCE_071: Asset = Asset {
    name: "basalt-v0.7.1-source.zip",
    url: "https://codeload.github.com/jesdga95/basalt/zip/refs/tags/v0.7.1",
    size: 9_773_216,
    sha256: "be92ad3ad27c37ac60f55ff30575cd8f00694a1db44682a78d2bdd1d7568a551",
};

/// The pinned source zip with the official converter of a Basalt release Plinth has verified. A Basalt build and the converter
/// that makes its packs have to come from the same release (the converter of v0.6.2 makes packs v0.7.x refuses), so an update to
/// a release without such a pin is not offered.
pub fn basalt_converter_pin(release_tag: &str) -> Option<Asset> {
    (release_tag == BASALT_RELEASE_VERSION).then_some(BASALT_SOURCE_071)
}

pub const CUDART_13_2: Asset = Asset {
    name: "cuda_cudart-windows-x86_64-13.2.51-archive.zip",
    url: "https://developer.download.nvidia.com/compute/cuda/redist/cuda_cudart/windows-x86_64/cuda_cudart-windows-x86_64-13.2.51-archive.zip",
    size: 3_092_970,
    sha256: "906b430b53e6396f7cbaa6874fbe7f9307a184e830b119a4ad3f58dc6e0165c6",
};

pub const CUBLAS_13_3: Asset = Asset {
    name: "libcublas-windows-x86_64-13.3.0.5-archive.zip",
    url: "https://developer.download.nvidia.com/compute/cuda/redist/libcublas/windows-x86_64/libcublas-windows-x86_64-13.3.0.5-archive.zip",
    size: 387_053_964,
    sha256: "438a88f07af3721eda15ed1f4d2b957ea810e29061b2a6292837f35520dbd212",
};

/// The official Basalt release the adapter installs (MIT, `jesdga95/basalt`): `bin/basalt.exe`, the serve tree, the tools
/// and the model profiles, without the CUDA runtime DLLs. Its release notes list Qwen4-35B-A3B and say the `.basalt`
/// format stays version 2. Size and SHA-256 are the ones api.github.com publishes for the file.
pub const BASALT_RELEASE_VERSION: &str = "v0.7.1";
pub const BASALT_RELEASE: Asset = Asset {
    name: "basalt-v0.7.1-windows-x64.zip",
    url: "https://github.com/jesdga95/basalt/releases/download/v0.7.1/basalt-v0.7.1-windows-x64.zip",
    size: 113_947_537,
    sha256: "bc39b60e2929ca274f693b7c7a76e988698a052a37c36f90765d9bac1aebe65c",
};

/// The Linux x64 archive of the same release (nested under `basalt-v0.7.1-linux-x64/`):
/// `bin/basalt` and friends, the serve tree, the tools and the data, without CUDA libraries —
/// its `bin/basalt` needs `libcudart.so.13`/`libcublas.so.13`/`libcublasLt.so.13`, which Plinth
/// installs as a component and puts on the loader path at start.
pub const BASALT_RELEASE_LINUX: Asset = Asset {
    name: "basalt-v0.7.1-linux-x64.tar.gz",
    url: "https://github.com/jesdga95/basalt/releases/download/v0.7.1/basalt-v0.7.1-linux-x64.tar.gz",
    size: 116_262_205,
    sha256: "fe705db232cc5c79ca892654d883a2350acd5d9d451d6326186e9e8f57dbb332",
};

/// The official Basalt release archive for this platform.
pub fn basalt_release_asset() -> Asset {
    if HostPlatform::host() == HostPlatform::Linux { BASALT_RELEASE_LINUX } else { BASALT_RELEASE }
}

/// The executable name inside the Basalt release archive on this platform.
pub fn basalt_exe_name() -> &'static str {
    if HostPlatform::host() == HostPlatform::Linux { "basalt" } else { "basalt.exe" }
}

/// Pin of the `basalt.exe` that loads the Qwen4 model (v0.6.2, locally compiled from
/// [`BASALT_SOURCE_COMMIT`]). No download exists for it; see `BasaltAdapter::install`.
pub const BASALT_EXE_SIZE: u64 = 207_360_512;
pub const BASALT_EXE_SHA256: &str = "0604d8dcfee097aaad5fb2ec50314d21fec29ab12cf2c6997c9f4ef54af6e2c7";

// ---- Checking ------------------------------------------------------------------------------

/// What a size check found for one URL of an asset.
#[derive(Debug, Clone, Serialize)]
pub struct UrlCheck {
    pub url: String,
    /// The source as a person reads it in a message (`gh-proxy.com (github.com)`).
    pub source: String,
    /// Why this URL did not answer at all, when it did not.
    pub error: Option<String>,
    /// The server's answer; `None` when the request itself failed (see `error`).
    pub head: Option<HeadInfo>,
    /// The server's size equals the pinned size.
    pub size_ok: bool,
    /// The server answered but does not state a size (GitHub source archives are generated and
    /// streamed). The pinned size and SHA-256 are then verified after the download.
    pub size_unknown: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct AssetCheck {
    pub asset: Asset,
    pub urls: Vec<UrlCheck>,
}

impl AssetCheck {
    /// At least one URL answers with the pinned size.
    pub fn reachable(&self) -> bool {
        self.urls.iter().any(|u| u.size_ok || u.size_unknown)
    }

    /// One sentence naming every source that failed and why; `None` when something answered.
    /// This is what a person gets instead of "cannot verify": which mirror was asked, and what it
    /// said.
    pub fn problem(&self) -> Option<String> {
        if self.reachable() {
            return None;
        }
        let reasons: Vec<String> = self
            .urls
            .iter()
            .map(|u| match (&u.error, u.head.as_ref().map(|h| h.status)) {
                (Some(e), _) => format!("{} did not answer ({e})", u.source),
                (None, Some(status)) if u.size_unknown => format!("{} answered HTTP {status}", u.source),
                (None, Some(status)) => format!("{} answered HTTP {status} with {} bytes, not the pinned {}", u.source, u.head.as_ref().and_then(|h| h.size).map(|s| s.to_string()).unwrap_or_else(|| "no".into()), self.asset.size),
                (None, None) => format!("{} did not answer", u.source),
            })
            .collect();
        Some(format!("{} ({} bytes) could not be fetched from any source: {}.", self.asset.name, self.asset.size, reasons.join("; ")))
    }
}

fn check_runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("tokio runtime"))
}

/// Asks every URL of every asset for its size (HEAD, or a one-byte range request) and compares it
/// with the pin. Downloads nothing. Blocking.
///
/// A source that does not answer is recorded, with its reason, and the walk goes on: one dead
/// mirror must not end the check of the others.
pub fn check_assets(assets: &[Asset], mirrors: &EngineMirrors) -> Result<Vec<AssetCheck>> {
    let cfg = HttpConfig { connect_timeout: Duration::from_secs(10), read_timeout: crate::mirrors::SOURCE_READ_TIMEOUT, ..HttpConfig::default() };
    let mut out = Vec::new();
    for a in assets {
        let mut urls = Vec::new();
        for u in a.urls(mirrors) {
            let source = crate::mirrors::source_label(&u);
            match check_runtime().block_on(head_url(&cfg, &u)) {
                Ok(head) => {
                    let size_ok = head.size == Some(a.size);
                    let size_unknown = head.size.is_none() && (200..300).contains(&head.status);
                    urls.push(UrlCheck { url: u, source, error: None, head: Some(head), size_ok, size_unknown });
                }
                Err(e) => urls.push(UrlCheck { url: u, source, error: Some(e.to_string()), head: None, size_ok: false, size_unknown: false }),
            }
        }
        out.push(AssetCheck { asset: *a, urls });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_packages_are_the_linux_builds_of_the_same_pins() {
        // Strata: same 0.1.77 engine, linux-x86_64 names.
        let s13 = strata_package_for(Backend::Cuda13, HostPlatform::Linux).unwrap();
        assert_eq!(s13.version, "0.1.77");
        assert_eq!(s13.asset.name, "strata-q4-lite-0.1.77-linux-x86_64-cuda-cuda13.tar.gz");
        assert_eq!(strata_package_for(Backend::Cuda12, HostPlatform::Linux).unwrap().asset, STRATA_ENGINE_LINUX_CUDA12);
        for (b, suffix) in [(Backend::HipRdna2, "rx6000"), (Backend::HipRdna3, "rx7900"), (Backend::HipRdna4, "rx9070"), (Backend::HipIgpu, "halo")] {
            let p = strata_package_for(b, HostPlatform::Linux).unwrap();
            assert_eq!(p.asset.name, format!("strata-q4-lite-0.1.76-linux-x86_64-hip-{suffix}.tar.gz"));
            assert!(p.asset.url.ends_with(p.asset.name));
        }
        for b in [Backend::HipRdna1, Backend::Sycl, Backend::Cpu, Backend::Vulkan] {
            assert!(strata_package_for(b, HostPlatform::Linux).is_none(), "{b:?}");
        }
        assert!(strata_package_for(Backend::HipIgpu, HostPlatform::Windows).is_none());
        // PolyStrata: same 0.1.66, linux-x64 CUDA 13 only.
        let p = poly_package_for(Backend::Cuda13, HostPlatform::Linux).unwrap();
        assert_eq!(p.version, "0.1.66");
        assert_eq!(p.asset, POLY_ENGINE_LINUX);
        for b in [Backend::HipRdna1, Backend::HipRdna2, Backend::HipRdna3, Backend::HipRdna4, Backend::HipIgpu, Backend::Cuda12] {
            assert!(poly_package_for(b, HostPlatform::Linux).is_none(), "{b:?}");
        }
        // The Windows catalogs are untouched by the platform split.
        assert_eq!(strata_package_for(Backend::Cuda13, HostPlatform::Windows).unwrap().asset, STRATA_ENGINE_CUDA13);
        assert_eq!(poly_package_for(Backend::HipRdna3, HostPlatform::Windows).unwrap().asset, POLY_ENGINE_HIP_RDNA3);
        assert_eq!(basalt_release_asset().name.contains("linux").eq(&cfg!(target_os = "linux")), true);
    }

    /// Every pinned asset of every engine takes the mirror first, whatever host it comes from: a mainland network
    /// reaches none of `github.com`, `codeload.github.com`, `raw.githubusercontent.com` or NVIDIA without one.
    #[test]
    fn every_pinned_asset_takes_the_mirror_first_whatever_its_host() {
        let m = EngineMirrors::defaults();
        let all = [
            STRATA_ENGINE_CUDA13,
            STRATA_ENGINE_LINUX_CUDA13,
            STRATA_CONTROL,
            STRATA_MAKE_PROFILE,
            POLY_ENGINE,
            POLY_CONTROL,
            CUDART_13_0,
            CUBLAS_13_3,
            BASALT_SOURCE,
            BASALT_SOURCE_071,
        ];
        for a in all {
            let u = a.urls(&m);
            assert_eq!(u.len(), 2, "{}", a.name);
            assert_eq!(u[0], format!("https://gh-proxy.com/{}", a.url), "{}", a.name);
            assert_eq!(u[1], a.url, "{}", a.name);
            // and with no mirror, the official address alone
            assert_eq!(a.urls(&EngineMirrors::none()), vec![a.url.to_string()], "{}", a.name);
        }
        // two mirrors, in the order the person set them, the official address last
        let two = EngineMirrors::new(["https://m1.example", "https://m2.example"]);
        let u = BASALT_RELEASE.urls(&two);
        assert_eq!(u, vec![format!("https://m1.example/{}", BASALT_RELEASE.url), format!("https://m2.example/{}", BASALT_RELEASE.url), BASALT_RELEASE.url.to_string()]);
    }

    #[test]
    fn a_missing_source_is_reported_with_its_name_and_reason() {
        let check = AssetCheck {
            asset: POLY_CONTROL,
            urls: vec![UrlCheck {
                url: format!("https://gh-proxy.com/{}", POLY_CONTROL.url),
                source: "gh-proxy.com (codeload.github.com)".into(),
                error: Some("the connection was closed".into()),
                head: None,
                size_ok: false,
                size_unknown: false,
            }],
        };
        let p = check.problem().unwrap();
        assert!(p.contains("gh-proxy.com (codeload.github.com)") && p.contains("did not answer"), "{p}");
        assert!(!p.contains("cannot verify"), "{p}");
    }

    #[test]
    fn every_pin_is_complete() {
        for a in [
            STRATA_ENGINE_CUDA13,
            STRATA_ENGINE_CUDA12,
            STRATA_ENGINE_LINUX_CUDA13,
            STRATA_ENGINE_LINUX_CUDA12,
            STRATA_ENGINE_LINUX_HIP_RDNA2,
            STRATA_ENGINE_LINUX_HIP_RDNA3,
            STRATA_ENGINE_LINUX_HIP_RDNA4,
            STRATA_ENGINE_LINUX_HIP_HALO,
            STRATA_CONTROL,
            STRATA_CONTROL_LINUX,
            STRATA_MAKE_PROFILE,
            POLY_ENGINE,
            POLY_ENGINE_LINUX,
            POLY_CONTROL,
            CUDART_13_0,
            CUBLAS_13_1,
            BASALT_SOURCE,
            BASALT_SOURCE_071,
            BASALT_RELEASE_LINUX,
            CUDART_13_2,
            CUBLAS_13_3,
        ] {
            assert!(a.url.starts_with("https://"), "{}", a.name);
            assert!(a.size > 0, "{}", a.name);
            assert!(plinth_core::hash::is_valid_sha256(a.sha256), "{}", a.name);
            assert!(!a.name.contains(['/', '\\']), "{}", a.name);
        }
        assert!(plinth_core::hash::is_valid_sha256(BASALT_EXE_SHA256));
        assert!(POLY_CONTROL.url.ends_with(POLY_CONTROL_COMMIT));
        assert!(BASALT_SOURCE.url.ends_with(BASALT_SOURCE_COMMIT));
    }
}
