//! The pinned files Plinth downloads to install Strata, PolyStrata and Basalt, and where they come
//! from. Every asset has an exact size and SHA-256; nothing is accepted on a name alone.
//!
//! URL order follows the prototype installer: for files on `github.com` a mirror
//! (`https://gh-proxy.com/<official url>`) is tried first and the official URL last. NVIDIA and
//! `codeload` / `raw.githubusercontent.com` files have no mirror. A mirror that serves different
//! bytes fails the SHA-256 check and the download is retried once from the official URL.

use std::sync::OnceLock;
use std::time::Duration;

use plinth_runtime::download::remote::{head_url, HeadInfo, HttpConfig};
use serde::Serialize;

use crate::error::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Asset {
    /// File name as downloaded.
    pub name: &'static str,
    /// The official URL.
    pub url: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

const MIRROR_PREFIX: &str = "https://gh-proxy.com/";

impl Asset {
    /// URLs in the order they are tried. The mirror is left out when `PLINTH_NO_MIRROR` is set.
    pub fn urls(&self) -> Vec<String> {
        self.urls_with(std::env::var_os("PLINTH_NO_MIRROR").is_none())
    }

    pub fn urls_with(&self, mirror: bool) -> Vec<String> {
        let mut v = Vec::new();
        if mirror && self.url.starts_with("https://github.com/") {
            v.push(format!("{MIRROR_PREFIX}{}", self.url));
        }
        v.push(self.url.to_string());
        v
    }
}

// ---- Strata --------------------------------------------------------------------------------

/// The Strata engine folder (strata-q4-lite.exe, strata.exe, CUDA 13 DLLs). Flat tar.gz.
pub const STRATA_ENGINE_CUDA13: Asset = Asset {
    name: "strata-q4-lite-0.1.74-windows-x86_64-cuda-cuda13.tar.gz",
    url: "https://github.com/Niko1221/Strata/releases/download/v0.2.26/strata-q4-lite-0.1.74-windows-x86_64-cuda-cuda13.tar.gz",
    size: 590_268_886,
    sha256: "11ed1b77d2142d684bb708d76c8168f39290473fb99845c8091d799025c708dd",
};

/// Pinned by the prototype but not offered: the adapters are verified for CUDA 13 only.
pub const STRATA_ENGINE_CUDA12: Asset = Asset {
    name: "strata-q4-lite-0.1.74-windows-x86_64-cuda-cuda12.tar.gz",
    url: "https://github.com/Niko1221/Strata/releases/download/v0.2.26/strata-q4-lite-0.1.74-windows-x86_64-cuda-cuda12.tar.gz",
    size: 966_723_948,
    sha256: "2954fdefa51d8473efe011391f5784147ef52bafd04277edc76fc4d4c38e7d96",
};

/// Embedded CPython 3.12 with numpy, plus the control server and the conversion tools.
pub const STRATA_CONTROL: Asset = Asset {
    name: "strata-control-0.1.74.1-windows-x86_64.zip",
    url: "https://github.com/Niko1221/Strata/releases/download/v0.2.26/strata-control-0.1.74.1-windows-x86_64.zip",
    size: 63_424_306,
    sha256: "ffc4848e65bacccc64487d9a1e0db330e5406edf2dfc8371828b916585f8cc68",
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
    name: "strata-poly-windows-x64-ba2ae79b8a871167.zip",
    url: "https://github.com/simplexai-labs/PolyStrata/releases/download/v0.2.20-poly.10-hotfix/strata-poly-windows-x64-ba2ae79b8a871167.zip",
    size: 90_080_488,
    sha256: "b06e211d0471cafe0e1afe3cb228fbc7453e6a2e0810b843b15eb290cc530297",
};

pub const POLY_CONTROL_COMMIT: &str = "df2c3ff3002cd8af4c914c7fe4ee21379a5210d3";

pub const POLY_CONTROL: Asset = Asset {
    name: "polystrata-control-df2c3ff3002cd8af4c914c7fe4ee21379a5210d3.zip",
    url: "https://codeload.github.com/simplexai-labs/PolyStrata/zip/df2c3ff3002cd8af4c914c7fe4ee21379a5210d3",
    size: 56_898_792,
    sha256: "7fb0e6456423e7871c3d1b37f581f9f66f1d7898579db35cc043151408ebf750",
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

/// Pin of the `basalt.exe` that loads the Qwen4 model (v0.6.2, locally compiled from
/// [`BASALT_SOURCE_COMMIT`]). No download exists for it; see `BasaltAdapter::install`.
pub const BASALT_EXE_SIZE: u64 = 207_360_512;
pub const BASALT_EXE_SHA256: &str = "0604d8dcfee097aaad5fb2ec50314d21fec29ab12cf2c6997c9f4ef54af6e2c7";

// ---- Checking ------------------------------------------------------------------------------

/// What a size check found for one URL of an asset.
#[derive(Debug, Clone, Serialize)]
pub struct UrlCheck {
    pub url: String,
    pub head: HeadInfo,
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
}

fn check_runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("tokio runtime"))
}

/// Asks every URL of every asset for its size (HEAD, or a one-byte range request) and compares it
/// with the pin. Downloads nothing. Blocking.
pub fn check_assets(assets: &[Asset], mirror: bool) -> Result<Vec<AssetCheck>> {
    let cfg = HttpConfig { connect_timeout: Duration::from_secs(10), ..HttpConfig::default() };
    let mut out = Vec::new();
    for a in assets {
        let mut urls = Vec::new();
        for u in a.urls_with(mirror) {
            let head = check_runtime()
                .block_on(head_url(&cfg, &u))
                .map_err(|e| Error::Download { url: u.clone(), reason: e.to_string() })?;
            let size_ok = head.size == Some(a.size);
            let size_unknown = head.size.is_none() && (200..300).contains(&head.status);
            urls.push(UrlCheck { url: u, head, size_ok, size_unknown });
        }
        out.push(AssetCheck { asset: *a, urls });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_files_get_a_mirror_first_and_others_do_not() {
        let u = STRATA_CONTROL.urls_with(true);
        assert_eq!(u.len(), 2);
        assert!(u[0].starts_with("https://gh-proxy.com/https://github.com/Niko1221/Strata/releases/download/"));
        assert_eq!(u[1], STRATA_CONTROL.url);
        assert_eq!(STRATA_CONTROL.urls_with(false), vec![STRATA_CONTROL.url.to_string()]);
        for a in [CUDART_13_0, CUBLAS_13_3, POLY_CONTROL, BASALT_SOURCE, BASALT_SOURCE_071, STRATA_MAKE_PROFILE] {
            assert_eq!(a.urls_with(true), vec![a.url.to_string()], "{}", a.name);
        }
    }

    #[test]
    fn every_pin_is_complete() {
        for a in [
            STRATA_ENGINE_CUDA13,
            STRATA_ENGINE_CUDA12,
            STRATA_CONTROL,
            STRATA_MAKE_PROFILE,
            POLY_ENGINE,
            POLY_CONTROL,
            CUDART_13_0,
            CUBLAS_13_1,
            BASALT_SOURCE,
            BASALT_SOURCE_071,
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
