//! Installing Strata, PolyStrata and the Basalt parts from the pinned assets in [`crate::assets`].
//!
//! Layout inside the library:
//!
//! * `components/<id>/` holds a part that several builds share: the Strata control bundle (the
//!   embedded Python 3.12 with numpy, the control server and the conversion tools), the PolyStrata
//!   control source, the CUDA runtime DLLs, the Basalt source and converter. A component is
//!   extracted next to its final name and renamed into place; its `component.json` receipt is
//!   written last, so a folder without one is an interrupted install and is redone.
//! * `engines/<engine>/<version>-<backend>/` holds the engine files and an `engine.json` that points
//!   at the components it needs (`lib:` paths, relative to the library root).
//!
//! Downloads go through [`Downloader`] (pinned size and SHA-256, mirror first, resumable); a verified
//! archive is kept until the completed folder is committed, so a cancelled or failed attempt can reuse it
//! after the downloader checks it again. Nothing is written outside the library.

use std::path::{Path, PathBuf};

use serde::Serialize;
use plinth_runtime::filelock::FileIdentity;

use crate::adapter::Progress;
use crate::assets::{self, Asset};
use crate::download::{DownloadRequest, Downloader};
use crate::engine_build::{self, BuildMeta};
use crate::error::{Error, IoContext, Result};
use crate::hardware::HardwareFacts;
use crate::extract;
use crate::library::{utc_iso, Library};
use crate::mirrors::EngineMirrors;
use crate::platform::{self, HostPlatform};
use crate::types::*;

const RECEIPT: &str = "component.json";

/// A shared part of an install.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Component {
    /// Embedded Python + Strata control server + conversion tools.
    StrataControl,
    /// The PolyStrata fork of the control server (source).
    PolyControl,
    /// CUDA 13.0 runtime DLLs for PolyStrata.
    PolyCuda,
    /// The Linux CUDA 13 runtime libraries (`libcudart.so.13` etc.), from the pinned llama.cpp
    /// cudart tarball of b12971: NVIDIA's redist archives carry no 13.0.96/13.1 Linux builds, and
    /// the llama.cpp runtime is the same libraries Plinth already pins for its own CUDA builds.
    PolyCudaLinux,
    /// Basalt serve tree and converter (source at commit 5772b8e8).
    BasaltSource,
    /// CUDA 13.2 runtime DLLs for Basalt.
    BasaltCuda,
    /// The Linux CUDA 13 libraries for Basalt (same pinned source as [`Component::PolyCudaLinux`]).
    BasaltCudaLinux,
    /// The official Basalt v0.7.1 converter (tools/convert and the tools it imports), flattened into one folder.
    BasaltConverter071,
    /// The Linux Strata control bundle (embedded CPython, `python/bin/python`).
    StrataControlLinux,
}

impl Component {
    pub fn id(self) -> &'static str {
        match self {
            Component::StrataControl => "strata-control-0.1.77",
            Component::StrataControlLinux => "strata-control-0.1.77-linux",
            Component::PolyControl => "polystrata-control-461eeedf",
            Component::PolyCuda => "cuda-13.0.96-cublas-13.1.0.3",
            Component::PolyCudaLinux => "cuda-13-linux",
            Component::BasaltSource => "basalt-source-5772b8e8",
            Component::BasaltCuda => "cuda-13.2.51-cublas-13.3.0.5",
            Component::BasaltCudaLinux => "cuda-13-linux-basalt",
            Component::BasaltConverter071 => "basalt-converter-v0.7.1",
        }
    }

    /// Short name used by `--only`.
    pub fn short(self) -> &'static str {
        match self {
            Component::StrataControl => "strata-control",
            Component::StrataControlLinux => "strata-control-linux",
            Component::PolyControl => "polystrata-control",
            Component::PolyCuda => "polystrata-cuda",
            Component::PolyCudaLinux => "polystrata-cuda-linux",
            Component::BasaltSource => "basalt-source",
            Component::BasaltCuda => "basalt-cuda",
            Component::BasaltCudaLinux => "basalt-cuda-linux",
            Component::BasaltConverter071 => "basalt-converter-071",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Component::StrataControl => "Python 3.12 with the Strata control server and conversion tools",
            Component::StrataControlLinux => "Python 3.12 with the Strata control server and conversion tools (Linux)",
            Component::PolyControl => "PolyStrata control server (source)",
            Component::PolyCuda => "NVIDIA CUDA 13.0 runtime libraries for PolyStrata",
            Component::PolyCudaLinux => "NVIDIA CUDA 13 runtime libraries for PolyStrata (Linux)",
            Component::BasaltSource => "Basalt serve tree and converter (source)",
            Component::BasaltCuda => "NVIDIA CUDA 13.2 runtime libraries for Basalt",
            Component::BasaltCudaLinux => "NVIDIA CUDA 13 runtime libraries for Basalt (Linux)",
            Component::BasaltConverter071 => "Basalt v0.7.1 converter (source)",
        }
    }

    pub fn assets(self) -> Vec<Asset> {
        match self {
            Component::StrataControl => vec![assets::STRATA_CONTROL, assets::STRATA_MAKE_PROFILE],
            Component::StrataControlLinux => vec![assets::STRATA_CONTROL_LINUX, assets::STRATA_MAKE_PROFILE],
            Component::PolyControl => vec![assets::POLY_CONTROL],
            Component::PolyCuda => vec![assets::CUDART_13_0, assets::CUBLAS_13_1],
            Component::PolyCudaLinux | Component::BasaltCudaLinux => vec![linux_cuda_asset()],
            Component::BasaltSource => vec![assets::BASALT_SOURCE],
            Component::BasaltCuda => vec![assets::CUDART_13_2, assets::CUBLAS_13_3],
            Component::BasaltConverter071 => vec![assets::BASALT_SOURCE_071],
        }
    }

    pub fn parse(s: &str) -> Option<Component> {
        [
            Component::StrataControl,
            Component::StrataControlLinux,
            Component::PolyControl,
            Component::PolyCuda,
            Component::PolyCudaLinux,
            Component::BasaltSource,
            Component::BasaltCuda,
            Component::BasaltCudaLinux,
            Component::BasaltConverter071,
        ]
        .into_iter()
        .find(|c| c.short() == s.to_ascii_lowercase())
    }
}

/// The pinned Linux CUDA 13 runtime tarball (llama.cpp b12971's `cudart-…-ubuntu-cuda-13.5`),
/// as one of the shared `assets::Asset` pins of the catalog.
fn linux_cuda_asset() -> Asset {
    let a = crate::llama_cpp::catalog::assets_for(Backend::Cuda13, HostPlatform::Linux)[1];
    Asset { name: a.file, url: Box::leak(a.url().into_boxed_str()), size: a.size, sha256: a.sha256 }
}

/// The control-bundle component for this platform.
pub fn strata_control_component() -> Component {
    if HostPlatform::host() == HostPlatform::Linux { Component::StrataControlLinux } else { Component::StrataControl }
}

/// PolyStrata's CUDA-libraries component for this platform.
pub fn poly_cuda_component() -> Component {
    if HostPlatform::host() == HostPlatform::Linux { Component::PolyCudaLinux } else { Component::PolyCuda }
}

/// Basalt's CUDA-libraries component for this platform.
pub fn basalt_cuda_component() -> Component {
    if HostPlatform::host() == HostPlatform::Linux { Component::BasaltCudaLinux } else { Component::BasaltCuda }
}

/// The interpreter inside an installed control bundle: `python/python.exe` on Windows,
/// `python/bin/python` on Linux.
pub fn control_python(dir: &Path) -> PathBuf {
    if HostPlatform::host() == HostPlatform::Linux {
        dir.join("python").join("bin").join("python")
    } else {
        dir.join("python").join("python.exe")
    }
}

pub fn components_dir(lib: &Library) -> PathBuf {
    lib.root().join("components")
}

pub fn component_dir(lib: &Library, c: Component) -> PathBuf {
    components_dir(lib).join(c.id())
}

/// The folder names an older Plinth used for a part whose pinned source has not changed since. Plinth 0.1.0 to 0.1.9
/// wrote the PolyStrata control source into `polystrata-control-df2c3ff3`, a name left over from the source revision before
/// `461eeedf`, while 0.1.9's own pin was already `461eeedf`. Such a folder is never identified by its name: it is used only
/// when its own receipt records the pinned assets (see [`installed_component`]).
fn legacy_ids(c: Component) -> &'static [&'static str] {
    match c {
        Component::PolyControl => &["polystrata-control-df2c3ff3"],
        _ => &[],
    }
}

/// Whether the receipt in `dir` records exactly the pinned assets of `c` (name, size and SHA-256 of every one). A receipt
/// the installer did not write (unreadable, another shape, another source) does not prove anything and is not used.
pub(crate) fn receipt_proves(dir: &Path, c: Component) -> bool {
    let Ok(bytes) = std::fs::read(dir.join(RECEIPT)) else { return false };
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes) else { return false };
    let want: Vec<serde_json::Value> = c.assets().iter().map(|a| serde_json::json!({ "name": a.name, "size": a.size, "sha256": a.sha256 })).collect();
    v.get("assets") == Some(&serde_json::Value::Array(want))
}

/// Where a shared part is installed: its own folder, or a folder an older Plinth wrote the very same pinned assets into.
///
/// The legacy folder is read as it is — never renamed, moved or removed — so an install that already holds the pinned source
/// keeps working offline, and its engine records the folder it really has. The name alone is never the identity: a legacy
/// folder whose receipt names another source (the real `df2c3ff3` archive of 0.1.8 and older) is not this component.
pub fn installed_component(lib: &Library, c: Component) -> Option<PathBuf> {
    let own = component_dir(lib, c);
    let own_is_real_dir = std::fs::symlink_metadata(&own)
        .is_ok_and(|m| !crate::reparse::metadata_is_link(&own, &m) && m.is_dir());
    if own_is_real_dir && own.join(RECEIPT).is_file() {
        return Some(own);
    }
    legacy_ids(c).iter().map(|id| components_dir(lib).join(id)).find(|d| {
        std::fs::symlink_metadata(d).is_ok_and(|m| !crate::reparse::metadata_is_link(d, &m) && m.is_dir())
            && d.join(RECEIPT).is_file()
            && receipt_proves(d, c)
    })
}

pub fn component_ready(lib: &Library, c: Component) -> bool {
    installed_component(lib, c).is_some()
}

/// The pieces of the Strata control component, if it is installed.
pub struct StrataControlPaths {
    pub dir: PathBuf,
    pub python: PathBuf,
    pub release_json: PathBuf,
}

pub fn strata_control(lib: &Library) -> Option<StrataControlPaths> {
    let c = strata_control_component();
    component_ready(lib, c).then(|| {
        let dir = component_dir(lib, c);
        StrataControlPaths { python: control_python(&dir), release_json: dir.join("BUNDLE.json"), dir }
    })
}

/// `<component>/<archive root>/terminal` of the PolyStrata control source, from its own folder or from the legacy folder a
/// 0.1.9 library already holds (see [`installed_component`]).
pub fn poly_control_dir(lib: &Library) -> Option<PathBuf> {
    poly_control_terminal(&installed_component(lib, Component::PolyControl)?)
}

/// The `terminal` tree inside a PolyStrata control component folder: the tree a start reads `serve/server.py` and
/// `tools/strata_tokenizer.py` from. The component folder beside it is not a control folder, so a record made from one
/// would name a folder a build cannot use.
pub fn poly_control_terminal(component: &Path) -> Option<PathBuf> {
    std::fs::read_dir(component).ok()?.flatten().map(|e| e.path().join("terminal")).find(|p| crate::polystrata::is_poly_control(p))
}

/// Basalt's flat converter folder and the Basalt serve tree, if the source component is installed.
pub fn basalt_source(lib: &Library) -> Option<(PathBuf, PathBuf)> {
    component_ready(lib, Component::BasaltSource).then(|| {
        let d = component_dir(lib, Component::BasaltSource);
        (d.join("converter"), d)
    })
}

/// The converter folder made for this Basalt release, when Plinth has it installed (only the pinned release).
pub fn basalt_converter_for(lib: &Library, version: &str) -> Option<PathBuf> {
    (version == assets::BASALT_RELEASE_VERSION && component_ready(lib, Component::BasaltConverter071)).then(|| component_dir(lib, Component::BasaltConverter071).join("converter"))
}

pub fn basalt_runtime_dir(lib: &Library) -> Option<PathBuf> {
    component_ready(lib, basalt_cuda_component()).then(|| component_dir(lib, basalt_cuda_component()))
}

/// What an install does, as data.
#[derive(Debug, Clone, Serialize)]
pub struct PlanItem {
    /// Name usable with `--only` (`engine` for the engine files themselves).
    pub name: String,
    pub label: String,
    pub assets: Vec<Asset>,
    pub present: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct InstallPlan {
    pub engine: EngineId,
    pub items: Vec<PlanItem>,
    /// Plain-language note about what cannot be installed.
    pub note: Option<String>,
}

impl InstallPlan {
    /// The bytes a download would add. An engine's packages are alternatives — one per card family, and a PC installs
    /// exactly one — so only the first of them is counted; adding them all would report 2.5 GB for a 181 MB download.
    pub fn download_bytes(&self) -> u64 {
        let mut counted_engine = false;
        self.items
            .iter()
            .filter(|i| !i.present)
            .filter(|i| {
                if i.name != "engine" {
                    return true;
                }
                let first = !counted_engine;
                counted_engine = true;
                first
            })
            .flat_map(|i| i.assets.iter())
            .map(|a| a.size)
            .sum()
    }

    /// Every file of every item that is not there yet (the checks a `--dry-run` or an update makes).
    pub fn all_assets(&self) -> Vec<Asset> {
        self.items.iter().flat_map(|i| i.assets.iter().copied()).collect()
    }
}

/// Said with the Basalt install: where the engine comes from and what it was and was not verified with.
pub const BASALT_EXE_NOTE: &str = "Basalt itself comes from the official release v0.7.1 (jesdga95/basalt, MIT, 114 MB, checked against the checksum Plinth has pinned). \
    Plinth does not lock that version: another Basalt version or a build of your own imports and starts the same way, the pinned checksum only confirms the source and the integrity of the download, and an incompatible build shows the engine's own error. \
    The converter is the one from the official v0.7.1 source (a separate 9.8 MB download, checked against its pinned checksum): the converter of v0.6.2 makes packs that v0.7.x refuses (\"the layer count is not whole groups of 4\"), so a pack belongs to the Basalt version that made it, and v0.7.1 needs a pack of its own, converted again (about 37 GB, only after you agree). \
    Plinth adds steps of its own to that conversion for the pinned model file: it hides the file's next-token block, it re-encodes the 24 Q6_K down-expert tensors of layers 16 to 39 as Q8_0 into a side file of about 7 GB (the engine has no fast kernel for Q6_K down experts), which is deleted when the pack has passed its checks, and it makes the MTP drafter from the file's own next-token layer. \
    Verified with Qwen4-35B-A3B from SC117 on one NVIDIA PC only.";

pub fn plan_install(lib: &Library, engine: EngineId) -> Result<InstallPlan> {
    plan_install_for_platform(lib, engine, HostPlatform::host())
}

/// The PolyStrata packages of one platform (CUDA 13 only on Linux).
fn poly_packages_for(platform: HostPlatform) -> &'static [assets::Package] {
    match platform {
        HostPlatform::Linux => &[assets::Package { backend: Backend::Cuda13, version: "0.1.66", asset: assets::POLY_ENGINE_LINUX }],
        _ => assets::POLY_PACKAGES,
    }
}

fn plan_install_for_platform(lib: &Library, engine: EngineId, platform: HostPlatform) -> Result<InstallPlan> {
    let comp = |c: Component| PlanItem { name: c.short().into(), label: c.label().into(), assets: c.assets(), present: component_ready(lib, c) };
    let installed = engine_build::installed_builds(lib, engine);
    // One engine item per Windows package. A PC installs the one its card needs (`Gate::package`), and the first is the
    // one `download_bytes` counts; the rest are listed so a person can see what exists for another card.
    let packages = |list: &[assets::Package]| -> Vec<PlanItem> {
        list.iter()
            .map(|p| PlanItem {
                name: "engine".into(),
                label: format!("{} engine, {} package ({})", engine.label(), p.backend.label(), p.asset.name),
                assets: vec![p.asset],
                present: installed.iter().any(|b| b.build.backend == p.backend && b.build.version == p.version),
            })
            .collect()
    };
    let (mut items, note) = match engine {
        EngineId::Strata => (
            vec![comp(strata_control_component())],
            Some(if platform == HostPlatform::Linux {
                "Strata ships CUDA 12/13 and HIP (RDNA 2-4, Strix Halo) packages on Linux. Plinth installs the one this PC's card needs.".to_string()
            } else {
                "Strata ships one engine package per card family: CUDA 13 for Turing and newer, CUDA 12 for Pascal and Volta (and any card on a \
                 driver older than 580), HIP for RDNA 2, 3 and 4, and SYCL for Intel Arc. Plinth installs the one this PC's card needs."
                    .to_string()
            }),
        ),
        EngineId::Polystrata => (vec![comp(strata_control_component()), comp(Component::PolyControl)], None),
        EngineId::Basalt => (
            vec![comp(strata_control_component()), comp(Component::BasaltConverter071), comp(basalt_cuda_component())],
            Some(BASALT_EXE_NOTE.to_string()),
        ),
        EngineId::LlamaCpp => return Err(Error::Unsupported("llama.cpp is installed by its own adapter (`plinth engine install --engine llama_cpp`).".into())),
        EngineId::Ninfer => return Err(Error::Unsupported("NInfer is not downloaded by Plinth; import your existing ninfer-serve folder in place.".into())),
        EngineId::Kvmem => return Err(Error::Unsupported("KVMem v0.20.poly2 is not downloaded by Plinth; import an unpacked kvmem/kvmem Windows x64 package in place.".into())),
    };
    let extra = match engine {
        EngineId::Strata => packages(assets::strata_packages_for(HostPlatform::host())),
        EngineId::Polystrata => {
            // The CUDA package needs NVIDIA's three runtime libraries next to the executable; a HIP package carries its own
            // ROCm runtime and fetches nothing.
            let mut v = vec![comp(poly_cuda_component())];
            v.extend(packages(poly_packages_for(HostPlatform::host())));
            v
        }
        _ => packages(&[assets::Package { backend: Backend::Cuda13, version: assets::BASALT_RELEASE_VERSION, asset: assets::basalt_release_asset() }]),
    };
    items.extend(extra);
    // The package for this PC is the one to run; the others are alternatives. A caller that has the hardware facts asks
    // [`plan_install_for`] and gets only that one.
    Ok(InstallPlan { engine, items, note })
}

/// [`plan_install`] narrowed to the package this PC's card needs, when the engine has one.
///
/// Used by the screens and the CLI, which know the hardware: an Intel Arc PC is told about the SYCL package alone, and
/// a card with no package at all gets the reasons from the adapter's probe instead of a plan.
pub fn plan_install_for(lib: &Library, engine: EngineId, hw: &HardwareFacts) -> Result<InstallPlan> {
    let mut plan = plan_install(lib, engine)?;
    let backend = package_backend(engine, hw);
    let asset = match (engine, backend) {
        (EngineId::Strata, Some(b)) => assets::strata_package(b).map(|p| p.asset),
        (EngineId::Polystrata, Some(b)) => assets::poly_package(b).map(|p| p.asset),
        (EngineId::Basalt, Some(_)) => Some(assets::basalt_release_asset()),
        _ => None,
    };
    plan.items.retain(|i| match i.name.as_str() {
        "engine" => asset.is_some_and(|a| i.assets.iter().any(|listed| listed.name == a.name)),
        name if name == poly_cuda_component().short() => backend.is_some_and(Backend::is_cuda),
        _ => true,
    });
    Ok(plan)
}

fn package_gate(engine: EngineId) -> Option<crate::qwen4::Gate> {
    match engine {
        EngineId::Strata => Some(crate::strata::GATE),
        EngineId::Polystrata => Some(crate::polystrata::GATE),
        EngineId::Basalt => Some(crate::basalt::GATE),
        EngineId::LlamaCpp => None,
        EngineId::Ninfer => None,
        EngineId::Kvmem => None,
    }
}

/// The packaged backend for this PC. Use the adapter's gate, including driver fallbacks.
pub fn package_backend(engine: EngineId, hw: &HardwareFacts) -> Option<Backend> {
    package_gate(engine)?.package(hw)
}

/// Pick the pinned build only after trying installed and local builds. Package selection is a hardware
/// check; an adapter's full support probe also describes its verified model, which isn't an install input.
pub fn download_build(adapter: &dyn crate::adapter::EngineAdapter, hw: &HardwareFacts) -> Result<BuildRef> {
    use crate::hwclass::{AmdFamily, HwClass};
    use plinth_core::msg::{Code, Coded};

    adapter.recommend_build(hw).ok_or_else(|| {
        let engine = adapter.id();
        let coded = if cfg!(windows) && matches!(engine, EngineId::Strata | EngineId::Polystrata)
            && HwClass::of(hw) == HwClass::Amd(AmdFamily::Unknown)
        {
            Coded::new(Code::EnginePackageUnknownRadeon).with("gpu", hw.primary_gpu().map(|g| g.name.as_str()).unwrap_or_default())
        } else {
            let reason = package_gate(engine).map(|gate| gate.check(hw).1.join(" ")).unwrap_or_default();
            Coded::new(Code::EnginePackageUnavailable).with("reason", reason)
        }.with("engine", engine.label());
        Error::refused(coded.code, coded.english(), coded.params)
    })
}

/// Whether an existing build can serve the same card as its recommended package.
pub fn compatible_package(engine: EngineId, hw: &HardwareFacts, backend: Backend) -> bool {
    match engine {
        EngineId::Strata => crate::strata::GATE.supports_package(hw, backend),
        EngineId::Polystrata => crate::polystrata::GATE.supports_package(hw, backend),
        EngineId::LlamaCpp => matches!(backend, Backend::Cpu | Backend::Vulkan)
            || crate::llama_cpp::catalog::compatible_cuda(backend, hw),
        EngineId::Basalt => package_backend(engine, hw) == Some(backend),
        EngineId::Ninfer => backend == Backend::Cuda13,
        EngineId::Kvmem => backend.gpu_vendor().is_some_and(|v| hw.gpus.iter().any(|g| g.vendor == v)),
    }
}

/// Whether a build the person already has can be used on this card, even when the catalog would not install it: the same rule
/// as [`compatible_package`], plus a CUDA 12.4 llama.cpp build on a Blackwell card, which runs through the driver's JIT of its
/// PTX (slower on the first load, without Blackwell's own kernels — see
/// [`crate::llama_cpp::catalog::runs_through_ptx_jit`]). The start says so
/// ([`crate::llama_cpp::catalog::ptx_jit_warning`]) and nothing refuses it. Installing and updating still follow
/// [`compatible_package`]: Plinth never downloads that build for such a card by itself.
pub fn usable_build(engine: EngineId, hw: &HardwareFacts, backend: Backend) -> bool {
    match engine {
        EngineId::LlamaCpp => matches!(backend, Backend::Cpu | Backend::Vulkan) || crate::llama_cpp::catalog::compatible_cuda(backend, hw) || crate::llama_cpp::catalog::runs_through_ptx_jit(backend, hw),
        _ => compatible_package(engine, hw, backend),
    }
}

/// Everything an installer needs.
pub struct Ctx<'a> {
    pub lib: &'a Library,
    pub dl: &'a dyn Downloader,
    pub sink: &'a dyn Progress,
    /// Disk budget from `PLINTH_MAX_NEW_BYTES`; `None` = no limit.
    pub budget: Option<plinth_runtime::budget::Budget>,
    /// The mirrors every asset is fetched through, in order, the official address last. Only bytes come from a
    /// mirror: the pinned size and SHA-256 still decide whether a file is used.
    pub mirrors: EngineMirrors,
}

impl Ctx<'_> {
    fn fetch(&self, a: &Asset) -> Result<PathBuf> {
        let dest = self.lib.downloads_dir().join(a.name);
        match crate::reparse::cache_file_kind(&dest) {
            crate::reparse::CacheFileKind::Protected => {
                return Err(Error::Unsupported(format!(
                    "The cached archive {} is a link or an unconfirmed filesystem entry; Plinth left it in place and did not download over it.",
                    dest.display()
                )));
            }
            crate::reparse::CacheFileKind::CloudRemote => {
                // The placeholder may have become remote after the precheck; reserve the full download+unpack need again
                // before the downloader opens/recalls its content.
                if let Some(b) = &self.budget {
                    b.check(&format!("install {}", a.name), a.size.saturating_mul(3))?;
                }
                need_space(self.lib, a.size.saturating_mul(2), &a.name)?;
            }
            _ => {}
        }
        let urls = a.urls(&self.mirrors);
        self.dl.download(&DownloadRequest { urls, dest: dest.clone(), expected_sha256: a.sha256.into(), expected_size: a.size }, self.sink).map_err(|e| {
            // The downloader already names every source it tried; this adds the asset, so a person knows which file of
            // the install was missing without reading the log.
            match e {
                Error::Download { url, reason } => Error::Download { url, reason: format!("{} ({}) could not be fetched: {reason}", a.name, a.size) },
                other => other,
            }
        })?;
        Ok(dest)
    }
}

fn need_space(lib: &Library, bytes: u64, what: &str) -> Result<()> {
    need_space_with(lib, bytes, what, &fs_available)
}

/// [`need_space`] with the reading of the free space handed in (a test must not depend on the disk).
fn need_space_with(lib: &Library, bytes: u64, what: &str, free_of: &dyn Fn(&Path) -> std::io::Result<u64>) -> Result<()> {
    std::fs::create_dir_all(lib.root()).at(lib.root())?;
    let free = free_of(lib.root()).map_err(|e| Error::Unsupported(format!("could not read the free space of {}: {e}", lib.root().display())))?;
    if free < bytes {
        return Err(Error::Unsupported(format!(
            "Not enough free space for {what} on the drive of {}: {:.1} GB needed, {:.1} GB free.",
            lib.root().display(),
            bytes as f64 / 1e9,
            free as f64 / 1e9
        )));
    }
    Ok(())
}

fn fs_available(dir: &Path) -> std::io::Result<u64> {
    #[cfg(test)]
    if let Some(free) = AVAILABLE_SPACE_OVERRIDE.with(|slot| slot.get()) {
        return Ok(free);
    }
    fs4::available_space(dir)
}

#[cfg(test)]
thread_local! {
    /// Test-only free-space reading, so a full component precheck can be refused without filling a real drive.
    static AVAILABLE_SPACE_OVERRIDE: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
fn with_available_space<R>(free: u64, f: impl FnOnce() -> R) -> R {
    let previous = AVAILABLE_SPACE_OVERRIDE.with(|slot| slot.replace(Some(free)));
    struct Restore(Option<u64>);
    impl Drop for Restore {
        fn drop(&mut self) {
            AVAILABLE_SPACE_OVERRIDE.with(|slot| slot.set(self.0));
        }
    }
    let _restore = Restore(previous);
    f()
}

/// The component pre-checks before anything is downloaded: the free disk space the unpack and download need next to
/// its own margin, and the bytes the disk budget (`PLINTH_MAX_NEW_BYTES`) should plan for. Both estimates are refined
/// only by archives that are currently local regular files and verify to the exact pinned bytes. A Cloud Files
/// placeholder whose data is not fully local is checked by metadata only here and keeps the full estimate; its
/// integrity is verified again after the budget/space gate before it is unpacked.
#[cfg(test)]
fn component_space_needs(assets: &[Asset], downloads: &Path) -> (u64, u64) {
    let (mut disk, mut budget) = (0u64, 0u64);
    for asset in assets {
        let path = downloads.join(asset.name);
        if let Some(unpacked) = component_cache_unpacked(None, asset, &path) {
            disk = disk.saturating_add(unpacked);
            budget = budget.saturating_add(unpacked);
        } else {
            disk = disk.saturating_add(asset.size.saturating_mul(2));
            budget = budget.saturating_add(asset.size.saturating_mul(3));
        }
    }
    (disk.saturating_add(512 << 20), budget)
}

fn component_space_needs_for(c: Component, downloads: &Path) -> (u64, u64) {
    let (mut disk, mut budget) = (0u64, 0u64);
    for asset in c.assets() {
        let path = downloads.join(asset.name);
        if let Some(unpacked) = component_cache_unpacked(Some(c), &asset, &path) {
            disk = disk.saturating_add(unpacked);
            budget = budget.saturating_add(unpacked);
        } else {
            disk = disk.saturating_add(asset.size.saturating_mul(2));
            budget = budget.saturating_add(asset.size.saturating_mul(3));
        }
    }
    (disk.saturating_add(512 << 20), budget)
}

#[cfg(test)]
fn component_space_needs_with(assets: &[Asset], downloads: &Path, verified: &dyn Fn(&Path, &Asset) -> bool) -> (u64, u64) {
    component_space_needs_with_unpacked(assets, downloads, verified, &|asset, path| cached_archive_unpacked(path, asset.size))
}

#[cfg(test)]
fn component_space_needs_with_unpacked(
    assets: &[Asset],
    downloads: &Path,
    verified: &dyn Fn(&Path, &Asset) -> bool,
    unpacked_of: &dyn Fn(&Asset, &Path) -> u64,
) -> (u64, u64) {
    let mut disk = 0u64;
    let mut budget = 0u64;
    for asset in assets {
        let path = downloads.join(asset.name);
        if verified(&path, asset) {
            // The archive is already on disk and checked: the only new bytes are what it unpacks to.
            let unpacked = unpacked_of(asset, &path);
            disk = disk.saturating_add(unpacked);
            budget = budget.saturating_add(unpacked);
        } else {
            // A download plus the unpacking estimate of the bytes it will produce.
            disk = disk.saturating_add(asset.size.saturating_mul(2));
            budget = budget.saturating_add(asset.size.saturating_mul(3));
        }
    }
    (disk.saturating_add(512 << 20), budget)
}

/// The unpacked size of a cache archive that is currently a local regular file with the exact pinned size and
/// SHA-256. Returns `None` (keeping the full download+unpack reservation) for a missing/unreadable entry, a link or
/// unknown reparse point, a Cloud Files placeholder that may recall on content access, a wrong size, or wrong bytes.
/// The file is opened with no-recall flags and the same handle is hashed/measured; metadata is rechecked afterwards so
/// a residency change fails closed instead of trusting a stale estimate.
fn component_cache_unpacked(c: Option<Component>, asset: &Asset, path: &Path) -> Option<u64> {
    use std::io::{Seek, SeekFrom};
    if crate::reparse::cache_file_kind(path) != crate::reparse::CacheFileKind::Local {
        return None;
    }
    let mut file = crate::reparse::open_local_cache_content(path)?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() != asset.size {
        return None;
    }
    let sha = crate::download::sha256_reader(&mut file, path).ok()?;
    if !sha.eq_ignore_ascii_case(asset.sha256) {
        return None;
    }
    file.seek(SeekFrom::Start(0)).ok()?;
    let unpacked = match c {
        Some(component) => cached_component_archive_unpacked_reader(component, asset, &mut file),
        None => cached_archive_unpacked_reader(asset.size, &mut file),
    };
    if crate::reparse::cache_file_kind(path) != crate::reparse::CacheFileKind::Local {
        return None;
    }
    Some(unpacked)
}

/// What a verified cached archive unpacks to for this component: the gzip trailer's decoded size for a `.tar.gz`, or
/// the uncompressed sizes of the zip entries this component's installer will actually write (read from the central
/// directory, not by decompressing them). Falls back to the pinned size when the archive exposes no total.
fn cached_component_archive_unpacked_reader(c: Component, asset: &Asset, file: &mut std::fs::File) -> u64 {
    if let Some(total) = extract::unpacked_size_from_file(file) {
        return total;
    }
    if std::io::Seek::seek(file, std::io::SeekFrom::Start(0)).is_err() {
        return asset.size;
    }
    let fallback = asset.size;
    let Ok(mut archive) = zip::ZipArchive::new(&mut *file) else { return fallback };
    let mut total = 0u64;
    for i in 0..archive.len() {
        let Ok(entry) = archive.by_index_raw(i) else { continue };
        let Ok(raw_name) = entry.name() else { continue };
        let name = raw_name.replace('\\', "/");
        let selected = match c {
            Component::PolyCuda => selected_nvidia_dll(&name, &["cudart64_13.dll", "cublas64_13.dll", "cublasLt64_13.dll"]),
            Component::BasaltCuda => selected_nvidia_dll(&name, &["cudart64_13.dll", "cublas64_13.dll", "cublasLt64_13.dll", "nvblas64_13.dll"]),
            Component::BasaltConverter071 => basalt_071_converter_entry(&name).is_some(),
            _ => true,
        };
        if selected {
            total = total.saturating_add(entry.size());
        }
    }
    if total == 0 {
        fallback
    } else {
        total
    }
}

#[cfg(test)]
fn cached_component_archive_unpacked(c: Component, asset: &Asset, path: &Path) -> u64 {
    let Some(mut file) = crate::reparse::open_local_cache_content(path) else { return asset.size };
    cached_component_archive_unpacked_reader(c, asset, &mut file)
}

fn selected_nvidia_dll(name: &str, dlls: &[&str]) -> bool {
    let Some(file) = name.rsplit('/').next() else { return false };
    name.contains("/bin/") && dlls.contains(&file)
}

/// The generic total for a verified archive that does not belong to a known component map (tests and future parts).
fn cached_archive_unpacked_reader(fallback: u64, file: &mut std::fs::File) -> u64 {
    if let Some(total) = extract::unpacked_size_from_file(file) {
        return total;
    }
    if std::io::Seek::seek(file, std::io::SeekFrom::Start(0)).is_err() {
        return fallback;
    }
    let Ok(mut archive) = zip::ZipArchive::new(&mut *file) else { return fallback };
    let mut total = 0u64;
    for i in 0..archive.len() {
        if let Ok(entry) = archive.by_index_raw(i) {
            total = total.saturating_add(entry.size());
        }
    }
    if total == 0 {
        fallback
    } else {
        total
    }
}

#[cfg(test)]
fn cached_archive_unpacked(path: &Path, fallback: u64) -> u64 {
    let Some(mut file) = crate::reparse::open_local_cache_content(path) else { return fallback };
    cached_archive_unpacked_reader(fallback, &mut file)
}

/// Whether `path` is the complete, published bytes of `asset` (regular, currently local file with the exact size
/// and SHA-256), so a component retry can reuse it without downloading it again. A link, an unknown/unreadable
/// reparse point, an online Cloud Files placeholder, a shorter file, or same-size other bytes are not a cache.
#[cfg(test)]
fn component_archive_verified(path: &Path, asset: &Asset) -> bool {
    component_cache_unpacked(None, asset, path).is_some()
}

/// Kept free next to the files an engine archive unpacks to, so the drive does not end up exactly full while the last and
/// largest file of a CUDA package is written.
const UNPACK_MARGIN: u64 = 256 << 20;

/// The space the unpacking of `archive` needs: what it really unpacks to, plus [`UNPACK_MARGIN`]. The gzip trailer of a
/// `.tar.gz` carries that size; a zip keeps no total that can be read for nothing, so twice the file is assumed for it.
fn unpack_needs(archive: &Path) -> Result<u64> {
    let packed = std::fs::metadata(archive).at(archive)?.len();
    let unpacked = extract::unpacked_size(archive).unwrap_or_else(|| packed.saturating_mul(2));
    Ok(unpacked.saturating_add(UNPACK_MARGIN))
}

/// The space check the unpacking itself gets: after the download and before the first file is written. The check that runs
/// before the download can only guess from the compressed size (`asset.size * 3`), while a CUDA package is several times
/// bigger once unpacked; a disk that is just big enough for the download is met at the largest file of it (issue #34).
fn check_unpack_space_with(lib: &Library, archive: &Path, what: &str, free_of: &dyn Fn(&Path) -> std::io::Result<u64>) -> Result<()> {
    let needs = unpack_needs(archive)?;
    let files = needs.saturating_sub(UNPACK_MARGIN);
    need_space_with(lib, needs, &format!("unpacking {what} ({:.1} GB of files once unpacked, {} MiB kept free)", files as f64 / 1e9, UNPACK_MARGIN >> 20), free_of)
}

fn check_unpack_space(lib: &Library, archive: &Path, what: &str) -> Result<()> {
    check_unpack_space_with(lib, archive, what, &fs_available)
}

fn fresh_dir(p: &Path) -> Result<()> {
    if p.exists() {
        std::fs::remove_dir_all(p).at(p)?;
    }
    std::fs::create_dir_all(p).at(p)
}

/// Moves a completed staging folder to its final name without replacing a target that appeared meanwhile. Windows
/// refuses to move a folder while any program holds a file in it open (error 5, or 32 for the folder itself); the
/// bounded retry in [`crate::fsretry::rename_no_replace`] waits for a short-lived scanner or a process that is just
/// exiting. A persistent lock, an existing target and every other error keep the operation, both paths and the
/// original OS error number, and are never reported as a missing write permission.
fn move_into_place(operation: &'static str, from: &Path, to: &Path) -> Result<()> {
    move_into_place_when(operation, from, to, &|| false)
}

fn move_into_place_when(
    operation: &'static str,
    from: &Path,
    to: &Path,
    cancelled: &dyn Fn() -> bool,
) -> Result<()> {
    match crate::fsretry::rename_no_replace_cancellable(from, to, cancelled) {
        Ok(()) => Ok(()),
        Err(crate::fsretry::MoveError::Cancelled) => Err(Error::Cancelled),
        Err(crate::fsretry::MoveError::Io(e)) => Err(Error::InstallMove {
            operation,
            from: from.to_path_buf(),
            to: to.to_path_buf(),
            os_error: e.raw_os_error,
            source: e.error,
        }),
    }
}

/// Test-only compatibility view of real links for probes that still pass metadata alone. Production callers use the
/// path-aware shared classifier so Cloud Files placeholders are not mistaken for links.
#[cfg(test)]
#[allow(dead_code)]
fn metadata_is_link(meta: &std::fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return true; // FILE_ATTRIBUTE_REPARSE_POINT
        }
    }
    false
}

/// The identity of the directory at `path`, without following a link in its last component. `None` for a link, a file,
/// an unreadable path or a platform that cannot tell the identity.
fn directory_identity(path: &Path) -> Option<FileIdentity> {
    let mut open = std::fs::OpenOptions::new();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Attributes only; never recall a cloud directory just to read its identity.
        open.access_mode(0x0080); // FILE_READ_ATTRIBUTES
        open.custom_flags(0x0200_0000 | 0x0020_0000 | 0x0010_0000); // BACKUP_SEMANTICS | OPEN_REPARSE_POINT | OPEN_NO_RECALL
    }
    #[cfg(not(windows))]
    {
        open.read(true);
    }
    let file = open.open(path).ok()?;
    let meta = file.metadata().ok()?;
    if crate::reparse::handle_is_link(path, &file, &meta) || !meta.is_dir() {
        return None;
    }
    plinth_runtime::filelock::file_identity(&file)
}

/// What an install is about to replace at its destination, and what confirms that the folder there is Plinth's own
/// install content (never a person's file, a link, or an unconfirmed folder).
#[derive(Debug, Clone, Copy)]
enum InstallTarget {
    Engine(EngineId),
    Component(Component),
}

impl InstallTarget {
    fn description(self) -> &'static str {
        match self {
            InstallTarget::Engine(_) => "engine build folder",
            InstallTarget::Component(_) => "component folder",
        }
    }

    fn confirms(self, path: &Path) -> bool {
        match self {
            InstallTarget::Engine(engine) => engine_build::install_record_is_for(path, engine),
            InstallTarget::Component(c) => {
                receipt_proves(path, c)
                    && std::fs::read(path.join(RECEIPT))
                        .ok()
                        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
                        .and_then(|v| v.get("component").and_then(|v| v.as_str()).map(|id| id == c.id()))
                        .unwrap_or(false)
            }
        }
    }
}

#[derive(Debug)]
enum TargetRefusal {
    Io(std::io::Error),
    Link,
    NotDir,
    Unconfirmed,
    Unidentified,
    Changed,
}

fn inspect_replaceable_target(path: &Path, target: InstallTarget) -> std::result::Result<Option<FileIdentity>, TargetRefusal> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(TargetRefusal::Io(e)),
    };
    if crate::reparse::metadata_is_link(path, &meta) {
        return Err(TargetRefusal::Link);
    }
    if !meta.is_dir() {
        return Err(TargetRefusal::NotDir);
    }
    if !target.confirms(path) {
        return Err(TargetRefusal::Unconfirmed);
    }
    directory_identity(path).map(Some).ok_or(TargetRefusal::Unidentified)
}

fn target_refusal_error(path: &Path, target: InstallTarget, refusal: TargetRefusal, changed_while_moving: bool) -> Error {
    let what = target.description();
    let shown = path.display();
    let changed = if changed_while_moving { " after changing while Plinth was moving it aside" } else { "" };
    match refusal {
        TargetRefusal::Io(source) => Error::Io { path: path.to_path_buf(), source },
        TargetRefusal::Link => Error::Unsupported(format!(
            "{shown} is a link, not a {what}; Plinth left the link in place{changed}, did not follow it, and nothing was replaced."
        )),
        TargetRefusal::NotDir => Error::Unsupported(format!(
            "{shown} is a file, not a {what}; Plinth left it in place{changed} and nothing was replaced."
        )),
        TargetRefusal::Unconfirmed => Error::Unsupported(format!(
            "{shown} is not a confirmed Plinth {what} (its install record is missing or different); Plinth left it in place{changed} and nothing was replaced."
        )),
        TargetRefusal::Unidentified => Error::Unsupported(format!(
            "{shown} is a {what} whose folder identity could not be confirmed; Plinth left it in place{changed} and nothing was replaced."
        )),
        TargetRefusal::Changed => Error::Unsupported(format!(
            "{shown} changed while Plinth was moving it aside; it was put back in place and nothing was replaced."
        )),
    }
}

fn unoccupied_replacement_backup(to: &Path) -> Result<PathBuf> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let parent = to.parent().ok_or_else(|| Error::Unsupported(format!("cannot choose a recovery name for {}", to.display())))?;
    let name = to.file_name().ok_or_else(|| Error::Unsupported(format!("cannot choose a recovery name for {}", to.display())))?;
    loop {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        // A dot-prefixed sibling: outside every install discovery scan, still next to the folder it holds so the
        // diagnostic path in the recovery error leads straight to it.
        let mut hidden = std::ffi::OsString::from(".");
        hidden.push(name);
        hidden.push(format!(".replaced-{}-{n}", std::process::id()));
        let candidate = parent.join(hidden);
        match std::fs::symlink_metadata(&candidate) {
            Ok(_) => continue,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(candidate),
            Err(e) => return Err(Error::Io { path: candidate, source: e }),
        }
    }
}

struct ParkedTarget {
    path: PathBuf,
    identity: FileIdentity,
}

/// Moves the existing destination aside under a fresh hidden sibling name so the replacement can be published without
/// overwriting anything. Returns `None` when there was no target to park. A file, a link or a folder whose install
/// record cannot be confirmed is refused in place, never moved or followed. If the target changes between the check
/// and the move, what was moved is put back before the error is returned (or kept under a named recovery path if a
/// competitor now blocks putting it back).
fn park_existing_target(operation: &'static str, to: &Path, target: InstallTarget, cancelled: &dyn Fn() -> bool) -> Result<Option<ParkedTarget>> {
    let expected = match inspect_replaceable_target(to, target) {
        Ok(v) => v,
        Err(refusal) => return Err(target_refusal_error(to, target, refusal, false)),
    };
    let Some(expected_id) = expected else { return Ok(None); };
    let backup = unoccupied_replacement_backup(to)?;
    match crate::fsretry::rename_no_replace_cancellable(to, &backup, cancelled) {
        Ok(()) => {}
        Err(crate::fsretry::MoveError::Cancelled) => return Err(Error::Cancelled),
        Err(crate::fsretry::MoveError::Io(e)) => {
            return Err(Error::InstallMoveAside { path: to.to_path_buf(), os_error: e.raw_os_error, source: e.error })
        }
    }
    match inspect_replaceable_target(&backup, target) {
        Ok(Some(actual)) if actual == expected_id => Ok(Some(ParkedTarget { path: backup, identity: actual })),
        other => {
            let refusal = match other {
                Ok(Some(_)) | Ok(None) => TargetRefusal::Changed,
                Err(refusal) => refusal,
            };
            let error = target_refusal_error(to, target, refusal, true);
            Err(restore_parked_after(operation, &backup, to, error))
        }
    }
}

fn restore_parked_after(operation: &'static str, backup: &Path, to: &Path, error: Error) -> Error {
    match crate::fsretry::rename_no_replace(backup, to) {
        Ok(()) => error,
        Err(rollback) => {
            let (os_error, reason) = match &error {
                Error::InstallMove { os_error, source, .. } => {
                    (*os_error, format!("{source}; putting the previous folder back failed: {}", rollback.error))
                }
                other => (None, format!("{other}; putting the previous folder back failed: {}", rollback.error)),
            };
            Error::InstallNeedsRecovery {
                operation,
                destination: to.to_path_buf(),
                backup: backup.to_path_buf(),
                os_error: os_error.or(rollback.raw_os_error),
                reason,
            }
        }
    }
}

/// Best-effort removal of the exact parked folder this replacement created. It checks the folder identity again so a
/// path replaced meanwhile by another folder or a link is never deleted; only a real directory with the parked identity
/// is removed, and never a discovered or shared name.
fn remove_parked_copy(parked: &ParkedTarget) {
    let path = &parked.path;
    let Ok(meta) = std::fs::symlink_metadata(path) else { return };
    if crate::reparse::metadata_is_link(path, &meta) || !meta.is_dir() {
        return;
    }
    let Some(identity) = directory_identity(path) else { return };
    if identity != parked.identity {
        return;
    }
    let _ = std::fs::remove_dir_all(path);
}

/// Puts `from` at `to` as one replacement step. An existing `to` is parked under a unique hidden sibling first; a failure
/// or cancellation before publishing restores it from there, so the old folder is never deleted before the new one is
/// accepted. A competing target that appears meanwhile is never overwritten: the no-replace move refuses it, and if
/// the parked old folder cannot be put back, the recovery error keeps and names that copy.
fn replace_into_place_when(
    operation: &'static str,
    from: &Path,
    to: &Path,
    target: InstallTarget,
    cancelled: &dyn Fn() -> bool,
) -> Result<()> {
    if cancelled() {
        return Err(Error::Cancelled);
    }
    let parked = park_existing_target(operation, to, target, cancelled)?;
    match move_into_place_when(operation, from, to, cancelled) {
        Ok(()) => {
            if let Some(parked) = &parked {
                remove_parked_copy(parked);
            }
            Ok(())
        }
        Err(error) => {
            let Some(parked) = &parked else { return Err(error); };
            Err(restore_parked_after(operation, &parked.path, to, error))
        }
    }
}

/// Runs `body` into `<final>.partial`; on success writes the receipt and renames to `final`. On any
/// error (including cancel) the partial folder is removed, and a committed replacement removes the
/// archives it fetched; a cancelled or failed one keeps those verified archives for a retry.
fn build_component(ctx: &Ctx<'_>, c: Component, body: &dyn Fn(&Path) -> Result<()>) -> Result<PathBuf> {
    let dest = component_dir(ctx.lib, c);
    // A link or a file at the component destination is refused without following it or replacing anything, even when
    // another installed copy exists.
    if let Ok(meta) = std::fs::symlink_metadata(&dest) {
        if crate::reparse::metadata_is_link(&dest, &meta) {
            return Err(target_refusal_error(&dest, InstallTarget::Component(c), TargetRefusal::Link, false));
        }
        if !meta.is_dir() {
            return Err(target_refusal_error(&dest, InstallTarget::Component(c), TargetRefusal::NotDir, false));
        }
    }
    if let Some(done) = installed_component(ctx.lib, c) {
        // the folder that holds the pinned assets, even when an older Plinth named it differently: nothing is fetched and
        // nothing is moved
        return Ok(done);
    }
    let downloads = ctx.lib.downloads_dir();
    let (disk_needed, budget_needed) = component_space_needs_for(c, &downloads);
    if let Some(b) = &ctx.budget {
        // the downloads and what they unpack to (about twice as much again; the unpacking asks again, exactly)
        b.check(&format!("install {}", c.label()), budget_needed)?;
    }
    need_space(ctx.lib, disk_needed, c.label())?;
    // A cache that was hydrated during the check may have become an online placeholder afterwards; re-check its
    // metadata-only estimate before the body can open/recall it. Local and missing entries keep the first result.
    if c.assets().iter().any(|asset| {
        !matches!(
            crate::reparse::cache_file_kind(&downloads.join(asset.name)),
            crate::reparse::CacheFileKind::Local | crate::reparse::CacheFileKind::Missing
        )
    }) {
        let (disk_again, budget_again) = component_space_needs_for(c, &downloads);
        if let Some(b) = &ctx.budget {
            b.check(&format!("install {}", c.label()), budget_again)?;
        }
        need_space(ctx.lib, disk_again, c.label())?;
    }
    if ctx.sink.cancelled() {
        return Err(Error::Cancelled);
    }
    let partial = PathBuf::from(format!("{}.partial", dest.display()));
    fresh_dir(&partial)?;
    let result = body(&partial).and_then(|()| {
        if ctx.sink.cancelled() {
            return Err(Error::Cancelled);
        }
        let receipt = serde_json::json!({
            "component": c.id(),
            "assets": c.assets().iter().map(|a| serde_json::json!({"name": a.name, "size": a.size, "sha256": a.sha256})).collect::<Vec<_>>(),
            "installed_at": utc_iso(std::time::SystemTime::now()),
        });
        let rp = partial.join(RECEIPT);
        std::fs::write(&rp, serde_json::to_vec_pretty(&receipt).expect("json")).at(&rp)?;
        if ctx.sink.cancelled() {
            return Err(Error::Cancelled);
        }
        replace_into_place_when("move a component folder into place", &partial, &dest, InstallTarget::Component(c), &|| ctx.sink.cancelled())
    });
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&partial);
    }
    result?;
    for asset in c.assets() {
        let archive = ctx.lib.downloads_dir().join(asset.name);
        if matches!(crate::reparse::cache_file_kind(&archive), crate::reparse::CacheFileKind::Protected) {
            continue;
        }
        let _ = std::fs::remove_file(&archive);
    }
    Ok(dest)
}

/// First path component removed (`PolyStrata-<sha>/terminal/x` -> `terminal/x`).
fn strip_first(name: &str) -> Option<&str> {
    name.split_once('/').map(|(_, rest)| rest).filter(|r| !r.is_empty())
}

/// Where an entry of the Basalt v0.7.1 source zip goes in a flat `converter` folder (tools/convert and the tools it imports, the
/// shape the conversion identity is computed over), or `None` for an entry the converter does not need.
pub(crate) fn basalt_071_converter_entry(n: &str) -> Option<PathBuf> {
    let rest = strip_first(n)?;
    let file = rest.rsplit('/').next()?;
    if file.starts_with("test_") || rest.contains("/testdata/") || rest.contains("/__pycache__/") {
        return None;
    }
    if let Some(r) = rest.strip_prefix("tools/convert/") {
        return Some(Path::new("converter").join(r));
    }
    // the draft vocabulary the converter reads from data/draft-vocab/, which Plinth's drafter step writes as the pack's
    if rest == "data/draft-vocab/qwen4-mtp.txt" {
        return Some(Path::new("converter").join(crate::basalt::mtp::DRAFT_VOCAB_TXT));
    }
    matches!(rest, "tools/tokenizer.py" | "tools/model_file.py" | "tools/gguf_reader.py" | "tools/ggufq.py" | "LICENSE").then(|| Path::new("converter").join(file))
}

/// The converter folder below `root` holds every file the pack identity is made from.
pub(crate) fn check_converter_files(root: &Path, zip: &Path) -> Result<()> {
    for f in crate::basalt::CONVERTER_FILES.iter().copied().chain([crate::basalt::mtp::DRAFT_VOCAB_TXT]) {
        if !root.join("converter").join(f).is_file() {
            return Err(Error::Archive { archive: zip.to_path_buf(), reason: format!("the converter has no {f}") });
        }
    }
    Ok(())
}

/// Installs one shared component (a no-op when its receipt is there).
pub fn install_component(ctx: &Ctx<'_>, c: Component) -> Result<PathBuf> {
    build_component(ctx, c, &|partial| match c {
        Component::StrataControl => {
            let zip = ctx.fetch(&assets::STRATA_CONTROL)?;
            let prof = ctx.fetch(&assets::STRATA_MAKE_PROFILE)?;
            extract::extract_zip(&zip, partial, &|n| Some(PathBuf::from(n)), "unpack strata-control", ctx.sink, ctx.budget.as_ref())?;
            for need in ["python/python.exe", "serve/server.py", "tools/qwen4_split_gguf.py", "tools/iq_pack.py", "tools/strata_tokenizer.py", "BUNDLE.json"] {
                if !partial.join(need).is_file() {
                    return Err(Error::Archive { archive: zip.clone(), reason: format!("the bundle has no {need}") });
                }
            }
            let tools = partial.join("tools");
            std::fs::copy(&prof, tools.join("make_profile.py")).at(tools.join("make_profile.py"))?;
            Ok(())
        }
        Component::StrataControlLinux => {
            let tar = ctx.fetch(&assets::STRATA_CONTROL_LINUX)?;
            let prof = ctx.fetch(&assets::STRATA_MAKE_PROFILE)?;
            extract::extract_tar_gz(&tar, partial, "unpack strata-control", ctx.sink, ctx.budget.as_ref())?;
            for need in ["python/bin/python", "serve/server.py", "tools/qwen4_split_gguf.py", "tools/iq_pack.py", "tools/strata_tokenizer.py", "BUNDLE.json"] {
                if !partial.join(need).is_file() {
                    return Err(Error::Archive { archive: tar.clone(), reason: format!("the bundle has no {need}") });
                }
            }
            // The bundled interpreter and its libraries resolve through the links the archive carries
            // (`python/bin/python` is a small launcher next to `python3.12`/`libpython`); make the
            // executable bits the archive intended, in case they were lost on the way.
            platform::make_executable(&partial.join("python/bin/python"));
            platform::make_executable(&partial.join("python/bin/python3.12"));
            let tools = partial.join("tools");
            std::fs::copy(&prof, tools.join("make_profile.py")).at(tools.join("make_profile.py"))?;
            Ok(())
        }
        Component::PolyControl => {
            let zip = ctx.fetch(&assets::POLY_CONTROL)?;
            extract::extract_zip(&zip, partial, &|n| Some(PathBuf::from(n)), "unpack polystrata-control", ctx.sink, ctx.budget.as_ref())?;
            let ok = std::fs::read_dir(partial).at(partial)?.flatten().any(|e| crate::polystrata::is_poly_control(&e.path().join("terminal")));
            if !ok {
                return Err(Error::Archive { archive: zip, reason: "no PolyStrata terminal folder (serve/server.py and tools/strata_tokenizer.py) in the source".into() });
            }
            Ok(())
        }
        Component::PolyCudaLinux | Component::BasaltCudaLinux => {
            // One pinned tarball (llama.cpp b12971's cudart) holds the three CUDA 13 libraries under
            // its own top folder; unpacked flat, the component folder is the libraries themselves.
            let tar = ctx.fetch(&linux_cuda_asset())?;
            extract::extract_tar_gz_flat(&tar, partial, "unpack cuda libraries", ctx.sink, ctx.budget.as_ref())?;
            for d in crate::llama_cpp::catalog::LINUX_CUDA13_LIBS {
                if !partial.join(d).is_file() {
                    return Err(Error::Unsupported(format!("The CUDA archive did not contain {d}.")));
                }
            }
            Ok(())
        }
        Component::PolyCuda | Component::BasaltCuda => {
            let (cudart, cublas, dlls): (Asset, Asset, &[&str]) = if c == Component::PolyCuda {
                (assets::CUDART_13_0, assets::CUBLAS_13_1, &["cudart64_13.dll", "cublas64_13.dll", "cublasLt64_13.dll"])
            } else {
                (assets::CUDART_13_2, assets::CUBLAS_13_3, &["cudart64_13.dll", "cublas64_13.dll", "cublasLt64_13.dll", "nvblas64_13.dll"])
            };
            for a in [cudart, cublas] {
                let zip = ctx.fetch(&a)?;
                let map = |n: &str| -> Option<PathBuf> {
                    let file = n.rsplit('/').next()?;
                    (n.contains("/bin/") && dlls.contains(&file)).then(|| PathBuf::from(file))
                };
                extract::extract_zip(&zip, partial, &map, &format!("unpack {}", a.name), ctx.sink, ctx.budget.as_ref())?;
            }
            for d in dlls {
                if !partial.join(d).is_file() {
                    return Err(Error::Unsupported(format!("The CUDA archives did not contain {d}.")));
                }
            }
            Ok(())
        }
        Component::BasaltConverter071 => {
            let zip = ctx.fetch(&assets::BASALT_SOURCE_071)?;
            extract::extract_zip(&zip, partial, &basalt_071_converter_entry, "unpack basalt-converter", ctx.sink, ctx.budget.as_ref())?;
            check_converter_files(partial, &zip)?;
            Ok(())
        }        Component::BasaltSource => {
            let zip = ctx.fetch(&assets::BASALT_SOURCE)?;
            // pass 1: the serve tree, the tools and the model profile, as in the compiled build's `src`
            let keep = |n: &str| -> Option<PathBuf> {
                let rest = strip_first(n)?;
                let file = rest.rsplit('/').next()?;
                if file.starts_with("test_") || rest.contains("/testdata/") {
                    return None;
                }
                let wanted = rest.starts_with("serve/")
                    || rest.starts_with("tools/")
                    || rest.starts_with("data/profiles/")
                    || matches!(rest, "LICENSE" | "THIRD_PARTY_LICENSES" | "requirements.txt");
                wanted.then(|| PathBuf::from(rest))
            };
            extract::extract_zip(&zip, partial, &keep, "unpack basalt-source", ctx.sink, ctx.budget.as_ref())?;
            // pass 2: the flat converter folder the conversion identity is computed over
            let conv = |n: &str| -> Option<PathBuf> {
                let rest = strip_first(n)?;
                let file = rest.rsplit('/').next()?;
                if file.starts_with("test_") || rest.contains("/testdata/") {
                    return None;
                }
                if let Some(r) = rest.strip_prefix("tools/convert/") {
                    return Some(Path::new("converter").join(r));
                }
                if rest == "data/draft-vocab/qwen4-mtp.txt" {
                    return Some(Path::new("converter").join(crate::basalt::mtp::DRAFT_VOCAB_TXT));
                }
                matches!(rest, "tools/tokenizer.py" | "tools/model_file.py" | "tools/gguf_reader.py" | "tools/ggufq.py").then(|| Path::new("converter").join(file))
            };
            extract::extract_zip(&zip, partial, &conv, "unpack basalt-converter", ctx.sink, ctx.budget.as_ref())?;
            for f in crate::basalt::CONVERTER_FILES {
                if !partial.join("converter").join(f).is_file() {
                    return Err(Error::Archive { archive: zip.clone(), reason: format!("the converter has no {f}") });
                }
            }
            if !partial.join("data").join("profiles").join("qwen4exp-41x256.prof").is_file() {
                return Err(Error::Archive { archive: zip, reason: "no qwen4exp-41x256.prof model profile".into() });
            }
            Ok(())
        }
    })
}

fn rel_to_lib(lib: &Library, p: &Path) -> PathBuf {
    p.strip_prefix(lib.root()).map(Path::to_path_buf).unwrap_or_else(|_| p.to_path_buf())
}

/// Hardlinks `from` to `to`; copies when the files are on different drives.
fn link_or_copy(from: &Path, to: &Path) -> Result<()> {
    if to.exists() {
        std::fs::remove_file(to).at(to)?;
    }
    if std::fs::hard_link(from, to).is_err() {
        std::fs::copy(from, to).at(to)?;
    }
    Ok(())
}

/// The source of a Strata or PolyStrata build installed from the pinned engine asset: the release its URL names.
fn pinned_upstream(repo: &str, files: &[Asset]) -> crate::build_manifest::Upstream {
    let tag = crate::update::release_of_url(files[0].url).unwrap_or_default();
    crate::build_manifest::Upstream::pinned(repo, tag, files)
}

/// Unpacks the engine archive into a staging folder, lets `finish` check it and name it, then
/// renames it to `<engine>/<version>-<backend>`.
fn install_engine_files(
    ctx: &Ctx<'_>,
    engine: EngineId,
    asset: &Asset,
    upstream: crate::build_manifest::Upstream,
    unpack: &dyn Fn(&Path, &Path) -> Result<()>,
    finish: &dyn Fn(&Path) -> Result<(BuildMeta, String)>,
) -> Result<InstalledBuild> {
    if let Some(done) = engine_build::installed_builds(ctx.lib, engine).into_iter().next() {
        return Ok(done);
    }
    if ctx.sink.cancelled() {
        return Err(Error::Cancelled);
    }
    if let Some(b) = &ctx.budget {
        b.check(&format!("install {}", engine.label()), asset.size.saturating_mul(3))?;
    }
    need_space(ctx.lib, asset.size * 3, engine.label())?;
    let parent = ctx.lib.engines_dir(engine);
    std::fs::create_dir_all(&parent).at(&parent)?;
    let staging = parent.join(".installing");
    fresh_dir(&staging)?;
    let run = || -> Result<InstalledBuild> {
        if ctx.sink.cancelled() {
            return Err(Error::Cancelled);
        }
        let archive = ctx.fetch(asset)?;
        // what the archive really unpacks to, now that it is here and before anything is written
        check_unpack_space(ctx.lib, &archive, engine.label())?;
        unpack(&archive, &staging)?;
        let (meta, dir_name) = finish(&staging)?;
        if ctx.sink.cancelled() {
            return Err(Error::Cancelled);
        }
        engine_build::write_engine_json(&staging, &meta, InstallMode::Downloaded, true)?;
        // what the pinned checksums made, recorded before anything in the folder is run: an update that meets this build again
        // checks its files against it before it reuses it
        crate::build_manifest::write(&staging, engine, &meta.build.version, upstream.clone())?;
        // what the build can do, found out and recorded now that its files are all there and checked (a failure here never fails the install)
        if let Some(staged) = engine_build::installed_from(&staging) {
            let _ = crate::caps::record_build(ctx.lib, &staged);
        }
        let dest = parent.join(&dir_name);
        if ctx.sink.cancelled() {
            return Err(Error::Cancelled);
        }
        replace_into_place_when("move the engine build into place", &staging, &dest, InstallTarget::Engine(engine), &|| ctx.sink.cancelled())?;
        let _ = std::fs::remove_file(&archive);
        engine_build::installed_from(&dest).ok_or_else(|| Error::NoBuild { engine: engine.label().into() })
    };
    let r = run();
    if r.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    r
}

/// Installs Strata: control bundle (Python, server, tools) plus the engine folder for one card family.
///
/// `backend` picks the pinned package ([`assets::strata_package`]); the adapter refuses a variant its gate does not
/// offer, so only a package that can run on this PC reaches here.
pub fn install_strata(ctx: &Ctx<'_>, backend: Backend) -> Result<InstalledBuild> {
    let platform = HostPlatform::host();
    let pkg = assets::strata_package_for(backend, platform)
        .ok_or_else(|| Error::Unsupported(format!("Strata ships no {} {} package.", platform.word(), backend.label())))?;
    let ctl = install_component(ctx, strata_control_component())?;
    let control_asset = if platform == HostPlatform::Linux { assets::STRATA_CONTROL_LINUX } else { assets::STRATA_CONTROL };
    install_engine_files(
        ctx,
        EngineId::Strata,
        &pkg.asset,
        pinned_upstream(crate::update::STRATA_REPO, &[pkg.asset, control_asset, assets::STRATA_MAKE_PROFILE]),
        &|archive, staging| extract::extract_tar_gz(archive, staging, "unpack strata engine", ctx.sink, ctx.budget.as_ref()).map(|_| ()),
        &|staging| {
            let info = crate::strata::detect_engine_checked(staging).map_err(|p| {
                let kind = match p.kind {
                    crate::strata::EngineProblemKind::Layout => "uses an unsupported package layout",
                    crate::strata::EngineProblemKind::Validation => "failed validation",
                };
                Error::Unsupported(format!("The downloaded Strata engine folder {kind}: {}; it was not installed.", p.reason))
            })?;
            if !info.declares_backend(backend) {
                return Err(Error::Unsupported(format!("The Strata archive declares {}, but the install plan selected {}.", info.backend_list(), backend.label())));
            }
            if let Some(required) = &info.min_runtime {
                let actual = crate::control::control_version_from_release(&ctl.join("BUNDLE.json"));
                crate::strata::check_control_requirement(required, actual.as_deref(), &format!("Strata {} ({})", info.version, info.shape.label()))
                    .map_err(|why| Error::Unsupported(format!("The installed Strata Control does not satisfy the engine package: {why}; it was not installed.")))?;
            }
            for exe in [info.exe.as_str(), "strata-q4-lite", "strata", "strata-vision"] {
                let p = staging.join(exe);
                if p.is_file() {
                    platform::make_executable(&p);
                }
            }
            let rel = |p: &Path| rel_to_lib(ctx.lib, p);
            let meta = BuildMeta {
                build: BuildRef { engine: EngineId::Strata, version: info.version, backend },
                commit: info.commit,
                server_exe_rel: PathBuf::from(&info.exe),
                linked_components: info.gguf_exe.map(|gguf| vec![("gguf_exe".into(), PathBuf::from(gguf))]).unwrap_or_default(),
                external_components: vec![],
                library_components: vec![
                    ("python".into(), rel(&control_python(&ctl))),
                    ("control_dir".into(), rel(&ctl)),
                    ("release_json".into(), rel(&ctl.join("BUNDLE.json"))),
                ],
                imported_from: PathBuf::new(),
            };
            let name = meta.build.dir_name();
            Ok((meta, name))
        },
    )
}

/// Installs PolyStrata: Python and tools from the Strata bundle, the PolyStrata control source, and the engine package
/// for one card family.
///
/// The CUDA package needs NVIDIA's CUDA 13 DLLs hardlinked next to `strata-poly.exe`; a HIP package carries its own
/// ROCm runtime in `rocm/` (named by its `BUILD.json` `lib_dirs`) and fetches nothing from NVIDIA.
pub fn install_polystrata(ctx: &Ctx<'_>, backend: Backend) -> Result<InstalledBuild> {
    let platform = HostPlatform::host();
    let pkg = assets::poly_package_for(backend, platform)
        .ok_or_else(|| Error::Unsupported(format!("PolyStrata ships no {} {} package.", platform.word(), backend.label())))?;
    let ctl = install_component(ctx, strata_control_component())?;
    install_component(ctx, Component::PolyControl)?;
    let cuda = backend.is_cuda().then(|| install_component(ctx, poly_cuda_component())).transpose()?;
    let control = poly_control_dir(ctx.lib).ok_or_else(|| Error::Unsupported("The PolyStrata control source is not usable.".into()))?;
    install_engine_files(
        ctx,
        EngineId::Polystrata,
        &pkg.asset,
        pinned_upstream(crate::update::POLYSTRATA_REPO, &[pkg.asset]),
        &|archive, staging| {
            if archive.extension().is_some_and(|e| e.eq_ignore_ascii_case("gz")) {
                extract::extract_tar_gz(archive, staging, "unpack polystrata engine", ctx.sink, ctx.budget.as_ref()).map(|_| ())
            } else {
                extract::extract_zip(archive, staging, &|n| Some(PathBuf::from(n)), "unpack polystrata engine", ctx.sink, ctx.budget.as_ref()).map(|_| ())
            }
        },
        &|staging| {
            if let Some(cuda) = &cuda {
                for d in crate::polystrata::cuda_predecessor_files() {
                    link_or_copy(&cuda.join(d), &staging.join(d))?;
                }
            }
            platform::make_executable(&staging.join(platform::exe_file("strata-poly")));
            platform::make_executable(&staging.join("strata-vision"));
            let info = crate::polystrata::detect_engine(staging, backend).ok_or_else(|| {
                Error::Unsupported(format!(
                    "The downloaded PolyStrata {} engine is not the pinned build (strata-poly size or SHA-256, BUILD.json, or the runtime files differ); it was not installed.",
                    backend.label()
                ))
            })?;
            let rel = |p: &Path| rel_to_lib(ctx.lib, p);
            let meta = BuildMeta {
                build: BuildRef { engine: EngineId::Polystrata, version: info.version, backend },
                commit: info.src,
                server_exe_rel: PathBuf::from(platform::exe_file("strata-poly")),
                linked_components: vec![],
                external_components: vec![],
                library_components: vec![("python".into(), rel(&control_python(&ctl))), ("control_dir".into(), rel(&control))],
                imported_from: PathBuf::new(),
            };
            let name = meta.build.dir_name();
            Ok((meta, name))
        },
    )
}

/// Installs Basalt from the official release (`assets::BASALT_RELEASE`): its executable, serve tree, tools and data, with the
/// Strata bundle's Python, the converter the pack identity is made from and the CUDA 13.2 libraries hardlinked in.
pub fn install_basalt(ctx: &Ctx<'_>) -> Result<InstalledBuild> {
    let parts = install_basalt_parts(ctx)?;
    let platform = HostPlatform::host();
    let release = assets::basalt_release_asset();
    let exe_name = assets::basalt_exe_name();
    install_engine_files(
        ctx,
        EngineId::Basalt,
        &release,
        crate::build_manifest::Upstream::pinned(crate::update::BASALT_REPO, assets::BASALT_RELEASE_VERSION, &[release, assets::BASALT_SOURCE_071]),
        &|archive, staging| {
            if platform == HostPlatform::Linux {
                extract::extract_tar_gz_flat(archive, staging, "unpack basalt", ctx.sink, ctx.budget.as_ref()).map(|_| ())
            } else {
                let strip = |n: &str| -> Option<PathBuf> { n.split_once('/').map(|(_, rest)| rest).filter(|r| !r.is_empty()).map(PathBuf::from) };
                extract::extract_zip(archive, staging, &strip, "unpack basalt", ctx.sink, ctx.budget.as_ref()).map(|_| ())
            }
        },
        &|staging| {
            if !staging.join("bin").join(exe_name).is_file() {
                return Err(Error::Unsupported(format!("The downloaded Basalt release does not contain bin/{exe_name}; it was not installed.")));
            }
            platform::make_executable(&staging.join("bin").join(exe_name));
            crate::update::other::link_tree(&parts.runtime_dir, &staging.join("runtime")).at(staging)?;
            crate::update::other::link_tree(&parts.converter_dir, &staging.join("converter")).at(staging)?;
            let meta = BuildMeta {
                build: BuildRef { engine: EngineId::Basalt, version: assets::BASALT_RELEASE_VERSION.into(), backend: Backend::Cuda13 },
                commit: None,
                server_exe_rel: PathBuf::from("bin").join(exe_name),
                linked_components: vec![("runtime_dir".into(), "runtime".into()), ("converter_dir".into(), "converter".into())],
                external_components: vec![],
                library_components: vec![("python".into(), rel_to_lib(ctx.lib, &parts.python))],
                imported_from: PathBuf::new(),
            };
            let name = meta.build.dir_name();
            Ok((meta, name))
        },
    )
}

/// Installs what Basalt needs apart from `basalt.exe`: Python, the source/converter and the CUDA
/// libraries. Returns the folders.
pub fn install_basalt_parts(ctx: &Ctx<'_>) -> Result<BasaltParts> {
    let ctl = install_component(ctx, strata_control_component())?;
    let src = install_component(ctx, Component::BasaltConverter071)?;
    let cuda = install_component(ctx, basalt_cuda_component())?;
    Ok(BasaltParts { python: control_python(&ctl), converter_dir: src.join("converter"), source_dir: src, runtime_dir: cuda })
}

/// Runs `f` with an installer context. Uses `downloader` when given, else a [`RuntimeDownloader`]
/// for this library. The mirrors are the shipped default ([`EngineMirrors::defaults`], `PLINTH_NO_MIRROR` honoured);
/// a caller with settings of its own passes them to [`with_ctx_and_mirrors`].
pub fn with_ctx<T>(lib: &Library, downloader: &Option<std::sync::Arc<dyn Downloader>>, sink: &dyn Progress, f: impl FnOnce(&Ctx<'_>) -> Result<T>) -> Result<T> {
    with_ctx_and_mirrors(lib, downloader, &EngineMirrors::defaults().honouring_no_mirror(), sink, f)
}

/// [`with_ctx`] with the mirror list the person configured (`Settings::github_mirrors`).
pub fn with_ctx_and_mirrors<T>(
    lib: &Library,
    downloader: &Option<std::sync::Arc<dyn Downloader>>,
    mirrors: &EngineMirrors,
    sink: &dyn Progress,
    f: impl FnOnce(&Ctx<'_>) -> Result<T>,
) -> Result<T> {
    let budget = lib.budget()?;
    match downloader {
        Some(d) => f(&Ctx { lib, dl: d.as_ref(), sink, budget, mirrors: mirrors.clone() }),
        None => {
            let d = crate::download::RuntimeDownloader::for_engine_assets(lib.root())?;
            f(&Ctx { lib, dl: &d, sink, budget, mirrors: mirrors.clone() })
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct BasaltParts {
    pub python: PathBuf,
    pub converter_dir: PathBuf,
    pub source_dir: PathBuf,
    pub runtime_dir: PathBuf,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_lists_the_right_assets_per_engine() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path());
        if HostPlatform::host() == HostPlatform::Linux {
            // The Linux plan: the CUDA pair of Strata 0.1.77, PolyStrata's Linux CUDA 13, Basalt's Linux archive.
            let s = plan_install_for_platform(&lib, EngineId::Strata, HostPlatform::Linux).unwrap();
            assert_eq!(s.items[0].name, "strata-control-linux");
            let engines: Vec<&Asset> = s.items.iter().filter(|i| i.name == "engine").flat_map(|i| i.assets.iter()).collect();
            assert_eq!(engines.len(), assets::STRATA_LINUX_PACKAGES.len());
            assert!(engines.contains(&&assets::STRATA_ENGINE_LINUX_HIP_RDNA3));
            assert!(engines.iter().all(|a| a.name.contains("-linux-x86_64-")));
            let p = plan_install_for_platform(&lib, EngineId::Polystrata, HostPlatform::Linux).unwrap();
            assert!(p.all_assets().contains(&assets::POLY_ENGINE_LINUX));
            assert!(!p.all_assets().contains(&assets::POLY_ENGINE));
            let b = plan_install_for_platform(&lib, EngineId::Basalt, HostPlatform::Linux).unwrap();
            assert!(b.items.iter().any(|i| i.name == "engine" && i.assets == vec![assets::BASALT_RELEASE_LINUX]));
            return;
        }
        let s = plan_install(&lib, EngineId::Strata).unwrap();
        assert_eq!(s.items[0].name, "strata-control");
        assert!(s.items.iter().all(|i| !i.present));
        // one engine item per Windows package, and only the first (the CUDA 13 build) is counted in the download figure:
        // a PC installs exactly one of them.
        let engines: Vec<&Asset> = s.items.iter().filter(|i| i.name == "engine").flat_map(|i| i.assets.iter()).collect();
        assert_eq!(engines.len(), assets::STRATA_PACKAGES.len(), "every variant is offered");
        assert_eq!(s.download_bytes(), 63_651_130 + 6_610 + assets::STRATA_ENGINE_CUDA13.size);
        // the plan for a card asks only about that card's package
        let rdna3 = HardwareFacts {
            gpus: vec![crate::GpuFacts { name: "AMD Radeon RX 7900 XTX".into(), vendor: crate::GpuVendor::Amd, vram_total_mib: 24_576, vram_free_mib: None, compute_capability: None, driver_version: None, uuid: None }],
            ram_total_bytes: 64 << 30,
            ram_free_bytes: None,
        };
        let narrow = plan_install_for(&lib, EngineId::Strata, &rdna3).unwrap();
        let chosen: Vec<&Asset> = narrow.items.iter().filter(|i| i.name == "engine").flat_map(|i| i.assets.iter()).collect();
        assert_eq!(chosen, vec![&assets::STRATA_ENGINE_HIP_RDNA3]);
        let hip = plan_install_for(&lib, EngineId::Polystrata, &rdna3).unwrap();
        assert!(hip.all_assets().contains(&assets::POLY_ENGINE_HIP_RDNA3));
        assert!(!hip.all_assets().contains(&assets::CUDART_13_0));
        let mut nvidia = rdna3.clone();
        nvidia.gpus[0].vendor = crate::GpuVendor::Nvidia;
        nvidia.gpus[0].compute_capability = Some((8, 9));
        nvidia.gpus[0].driver_version = Some("579.00".into());
        let fallback = plan_install_for(&lib, EngineId::Strata, &nvidia).unwrap();
        assert!(fallback.all_assets().contains(&assets::STRATA_ENGINE_CUDA12));
        assert!(!fallback.all_assets().contains(&assets::STRATA_ENGINE_CUDA13));
        let p = plan_install(&lib, EngineId::Polystrata).unwrap();
        assert_eq!(p.items.iter().filter(|i| i.name == "engine").flat_map(|i| i.assets.iter()).count(), assets::POLY_PACKAGES.len());
        assert!(p.note.is_none());
        let b = plan_install(&lib, EngineId::Basalt).unwrap();
        assert!(b.note.unwrap().contains("official release v0.7.1"));
        assert!(b.items.iter().any(|i| i.name == "engine" && i.assets == vec![assets::BASALT_RELEASE]));
        assert_eq!(b.items.iter().map(|i| i.name.as_str()).last(), Some("engine"));
        assert!(plan_install(&lib, EngineId::LlamaCpp).is_err());
    }

    /// The CUDA 12.4 build is never installed for a Blackwell card, but a build the person already has is used there through the
    /// driver's JIT instead of being refused (and the start warns).
    #[test]
    fn an_existing_build_is_usable_even_when_the_catalog_would_not_install_it() {
        let blackwell = HardwareFacts {
            gpus: vec![crate::GpuFacts { name: "RTX 5070 Ti".into(), vendor: crate::GpuVendor::Nvidia, vram_total_mib: 16_303, vram_free_mib: None, compute_capability: Some((12, 0)), driver_version: Some("621.40".into()), uuid: None }],
            ram_total_bytes: 32 << 30,
            ram_free_bytes: None,
        };
        if HostPlatform::host() == HostPlatform::Linux {
            // On Linux the CUDA 12 archive is 12.8 with sm_120 code: it is the catalog's own pick there.
            assert!(compatible_package(EngineId::LlamaCpp, &blackwell, Backend::Cuda12));
            assert!(usable_build(EngineId::LlamaCpp, &blackwell, Backend::Cuda12));
        } else {
            assert!(!compatible_package(EngineId::LlamaCpp, &blackwell, Backend::Cuda12), "the catalog never installs it for this card");
            assert!(usable_build(EngineId::LlamaCpp, &blackwell, Backend::Cuda12), "but the build the person has runs through the JIT");
        }
        assert!(usable_build(EngineId::LlamaCpp, &blackwell, Backend::Cuda13));
        assert!(!usable_build(EngineId::LlamaCpp, &blackwell, Backend::HipRdna3), "another engine's package is not a llama.cpp build");
        // on a card the 12.4 zip has kernels for, compatible and usable agree
        let mut ada = blackwell.clone();
        ada.gpus[0].compute_capability = Some((8, 9));
        assert!(compatible_package(EngineId::LlamaCpp, &ada, Backend::Cuda12) && usable_build(EngineId::LlamaCpp, &ada, Backend::Cuda12));
        // the JIT route is llama.cpp's: another engine follows its own package rule
        assert!(!usable_build(EngineId::Basalt, &blackwell, Backend::Cuda12), "the JIT route is llama.cpp's; Basalt keeps its own package rule");
    }

    #[test]
    fn a_component_folder_without_a_receipt_is_not_ready() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path());
        std::fs::create_dir_all(component_dir(&lib, Component::StrataControl)).unwrap();
        assert!(!component_ready(&lib, Component::StrataControl));
        assert!(strata_control(&lib).is_none());
        std::fs::write(component_dir(&lib, Component::StrataControl).join(RECEIPT), b"{}").unwrap();
        assert!(component_ready(&lib, Component::StrataControl));
    }

    /// The component folder is the identity of the source it holds, and `build_component` skips a folder whose receipt
    /// exists. The old id (`df2c3ff3`) would keep an earlier control server after the pinned source moved to
    /// `461eeedf` (v0.2.20-poly.12): the engine would then pair with a control that does not know its flags.
    #[test]
    fn the_polystrata_control_component_is_named_for_the_pinned_source() {
        assert_eq!(Component::PolyControl.id(), "polystrata-control-461eeedf");
        assert!(assets::POLY_CONTROL.name.contains(assets::POLY_CONTROL_COMMIT), "the asset names the same commit: {}", assets::POLY_CONTROL.name);
        assert!(assets::POLY_CONTROL_COMMIT.starts_with("461eeedf"));
    }

    // ---- a 0.1.9 library's PolyStrata control folder --------------------------------------------------------------------
    //
    // 0.1.0 to 0.1.9 named the folder `polystrata-control-df2c3ff3` (the source revision before 0.1.9's pin). 0.1.9's
    // POLY_CONTROL was already the pinned `461eeedf` archive, so such a folder holds the pinned source; older libraries
    // hold the real `df2c3ff3` archive under the same name. The folder name alone cannot tell them apart: its receipt can.

    /// The archive root the pinned control ZIP unpacks to: `PolyStrata-<commit>/terminal`.
    fn poly_control_root(dir: &Path) -> PathBuf {
        dir.join(format!("PolyStrata-{}", &assets::POLY_CONTROL_COMMIT[..8])).join("terminal")
    }

    /// A folder shaped like an extracted PolyStrata control source (nothing runs it).
    fn a_poly_control_folder(dir: &Path) -> PathBuf {
        let terminal = poly_control_root(dir);
        std::fs::create_dir_all(terminal.join("tools")).unwrap();
        std::fs::write(terminal.join("tools").join("strata_tokenizer.py"), b"# tokenizer\n").unwrap();
        std::fs::create_dir_all(terminal.join("serve")).unwrap();
        std::fs::write(terminal.join("serve").join("server.py"), b"# serves strata-poly\n").unwrap();
        terminal
    }

    /// The receipt `build_component` writes for a component.
    fn component_receipt(dir: &Path, component: &str, assets: &[Asset]) {
        let receipt = serde_json::json!({
            "component": component,
            "assets": assets.iter().map(|a| serde_json::json!({"name": a.name, "size": a.size, "sha256": a.sha256})).collect::<Vec<_>>(),
            "installed_at": "2026-01-01T00:00:00Z",
        });
        std::fs::write(dir.join(RECEIPT), serde_json::to_vec_pretty(&receipt).unwrap()).unwrap();
    }

    /// The archive 0.1.8 and older really pinned for the same folder name: another source, another size and hash.
    fn the_old_poly_control_archive() -> Asset {
        Asset {
            name: "polystrata-control-df2c3ff3002cd8af4c914c7fe4ee21379a5210d3.zip",
            url: "https://codeload.github.com/simplexai-labs/PolyStrata/zip/df2c3ff3002cd8af4c914c7fe4ee21379a5210d3",
            size: 56_898_792,
            sha256: "7fb0e6456423e7871c3d1b37f581f9f66f1d7898579db35cc043151408ebf750",
        }
    }

    /// A 0.1.9 library already holds the pinned control source, under the old folder name. The install plan must not
    /// offer its 58.8 MB again, and the folder must stay where it is and stay the one a start records.
    #[test]
    fn a_v0_1_9_polystrata_control_folder_is_the_pinned_source_and_is_not_moved() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let legacy = components_dir(&lib).join("polystrata-control-df2c3ff3");
        let terminal = a_poly_control_folder(&legacy);
        component_receipt(&legacy, "polystrata-control-df2c3ff3", &[assets::POLY_CONTROL]);

        let empty = Library::new(t.path().join("empty"));
        let before = plan_install(&empty, EngineId::Polystrata).unwrap().download_bytes();
        let plan = plan_install(&lib, EngineId::Polystrata).unwrap();
        let item = plan.items.iter().find(|i| i.name == "polystrata-control").expect("the control part is listed");
        assert!(item.present, "the pinned source is already installed, under the folder 0.1.9 used");
        assert_eq!(plan.download_bytes(), before - assets::POLY_CONTROL.size, "nothing of the control is offered again");
        assert!(component_ready(&lib, Component::PolyControl));
        assert_eq!(poly_control_dir(&lib), Some(terminal), "a start records the folder that is really there");
        assert!(legacy.join(RECEIPT).is_file(), "the old folder is read, never renamed, moved or removed");
        assert!(!component_dir(&lib, Component::PolyControl).exists(), "nothing is copied into the new name");
    }

    /// A library from 0.1.8 and older holds the real `df2c3ff3` source under that name. It is not the pinned component,
    /// and Plinth does not delete it or pass it off as one.
    #[test]
    fn a_legacy_polystrata_control_folder_with_another_source_is_not_the_pinned_component_and_is_kept() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let legacy = components_dir(&lib).join("polystrata-control-df2c3ff3");
        a_poly_control_folder(&legacy);
        component_receipt(&legacy, "polystrata-control-df2c3ff3", &[the_old_poly_control_archive()]);

        assert!(!component_ready(&lib, Component::PolyControl), "another source under the old name is not the pinned one");
        assert_eq!(poly_control_dir(&lib), None);
        let plan = plan_install(&lib, EngineId::Polystrata).unwrap();
        assert!(!plan.items.iter().find(|i| i.name == "polystrata-control").unwrap().present, "the pinned control has to be installed");
        assert!(legacy.join(RECEIPT).is_file(), "the folder is left exactly as it was");
    }

    /// A name, no receipt or an unreadable receipt is an interrupted or foreign folder, never proof of the pinned source.
    #[test]
    fn a_legacy_folder_proves_nothing_without_a_receipt_that_records_the_pinned_assets() {
        let t = tempfile::tempdir().unwrap();
        for (why, receipt) in [
            ("no receipt", None),
            ("a broken receipt", Some(&b"{not json"[..])),
            ("a receipt of other assets", Some(&b"{\"assets\":[]}"[..])),
        ] {
            let lib = Library::new(t.path().join(why.replace(' ', "-")));
            let legacy = components_dir(&lib).join("polystrata-control-df2c3ff3");
            a_poly_control_folder(&legacy);
            if let Some(bytes) = receipt {
                std::fs::write(legacy.join(RECEIPT), bytes).unwrap();
            }
            assert!(!component_ready(&lib, Component::PolyControl), "{why} is not the pinned component");
            assert_eq!(poly_control_dir(&lib), None, "{why}");
        }
    }

    /// A folder the downloader writes for the tests, charged nowhere and never fetched from a network.
    struct AFile(&'static [u8]);
    impl Downloader for AFile {
        fn download(&self, req: &DownloadRequest, _: &dyn Progress) -> Result<()> {
            std::fs::create_dir_all(req.dest.parent().unwrap()).unwrap();
            std::fs::write(&req.dest, self.0).unwrap();
            Ok(())
        }
    }

    /// The pinned control ZIP, small enough to build here: `PolyStrata-<commit>/terminal/{serve/server.py,tools/strata_tokenizer.py}`.
    fn a_poly_control_zip() -> Vec<u8> {
        use std::io::Write;
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let root = format!("PolyStrata-{}/terminal", &assets::POLY_CONTROL_COMMIT[..8]);
        for (name, body) in [("serve/server.py", &b"# serves strata-poly\n"[..]), ("tools/strata_tokenizer.py", &b"# tokenizer\n"[..])] {
            w.start_file(format!("{root}/{name}"), zip::write::SimpleFileOptions::default()).unwrap();
            w.write_all(body).unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    /// A fresh install writes the pinned folder and leaves a 0.1.9 folder (and the old source in one) untouched: no
    /// migration, nothing removed. A failed unpack leaves no half-written component, and the next attempt succeeds.
    #[test]
    fn a_fresh_install_writes_the_pinned_folder_and_a_failed_one_leaves_nothing_to_retry() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let legacy = components_dir(&lib).join("polystrata-control-df2c3ff3");
        a_poly_control_folder(&legacy);
        let old = the_old_poly_control_archive();
        component_receipt(&legacy, "polystrata-control-df2c3ff3", std::slice::from_ref(&old));
        let before = std::fs::read(legacy.join(RECEIPT)).unwrap();

        // the first attempt gets an archive that is not one: the component is not written and nothing is left behind
        let bad: std::sync::Arc<dyn Downloader> = std::sync::Arc::new(AFile(b"not a zip"));
        let e = with_ctx(&lib, &Some(bad), &crate::adapter::NoProgress, |ctx| install_component(ctx, Component::PolyControl)).unwrap_err();
        assert!(matches!(e, Error::Archive { .. } | Error::Io { .. }), "{e}");
        let partial = PathBuf::from(format!("{}.partial", component_dir(&lib, Component::PolyControl).display()));
        assert!(!partial.exists(), "an interrupted install leaves no folder that looks like a component");
        assert!(!component_dir(&lib, Component::PolyControl).exists());

        // the retry has the pinned archive: the component is written under the pinned name, and the old folder stays as it is
        let good: std::sync::Arc<dyn Downloader> = std::sync::Arc::new(AFile(Box::leak(a_poly_control_zip().into_boxed_slice())));
        let dir = with_ctx(&lib, &Some(good), &crate::adapter::NoProgress, |ctx| install_component(ctx, Component::PolyControl)).unwrap();
        assert_eq!(dir, component_dir(&lib, Component::PolyControl));
        assert!(receipt_proves(&dir, Component::PolyControl), "its receipt records the pinned assets");
        assert_eq!(poly_control_dir(&lib), Some(poly_control_root(&dir)));
        assert_eq!(std::fs::read(legacy.join(RECEIPT)).unwrap(), before, "the old folder is byte-for-byte as it was");
    }

    #[test]
    fn short_names_round_trip() {
        for c in [
            Component::StrataControl,
            Component::StrataControlLinux,
            Component::PolyControl,
            Component::PolyCuda,
            Component::PolyCudaLinux,
            Component::BasaltSource,
            Component::BasaltCuda,
            Component::BasaltCudaLinux,
            Component::BasaltConverter071,
        ] {
            assert_eq!(Component::parse(c.short()), Some(c));
        }
        assert_eq!(Component::parse("nope"), None);
    }

    #[test]
    fn archive_roots_are_stripped() {
        assert_eq!(strip_first("basalt-5772/serve/a.py"), Some("serve/a.py"));
        assert_eq!(strip_first("basalt-5772/"), None);
        assert_eq!(strip_first("README"), None);
    }

    // ---- the space the unpacking needs (issue #34) ----

    fn a_tar_gz_with(path: &Path, name: &str, bytes: usize) {
        let gz = flate2::write::GzEncoder::new(std::fs::File::create(path).unwrap(), flate2::Compression::fast());
        let mut b = tar::Builder::new(gz);
        let mut h = tar::Header::new_gnu();
        h.set_size(bytes as u64);
        h.set_mode(0o644);
        h.set_cksum();
        b.append_data(&mut h, name, vec![7u8; bytes].as_slice()).unwrap();
        b.into_inner().unwrap().finish().unwrap();
    }

    fn a_zip_with(path: &Path, name: &str, bytes: usize) {
        use std::io::Write;
        let mut w = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        w.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
        w.write_all(&vec![7u8; bytes]).unwrap();
        w.finish().unwrap();
    }

    /// A `.tar.gz` says what it unpacks to in its gzip trailer; a zip keeps no such total, so twice its size is assumed. The
    /// margin is always added on top, because the check that runs before the download counts the compressed size only.
    #[test]
    fn the_unpacking_gets_a_check_of_the_space_it_really_needs() {
        let t = tempfile::tempdir().unwrap();
        let four_mib = 4u64 << 20;
        let tgz = t.path().join("strata-engine.tar.gz");
        a_tar_gz_with(&tgz, "cublas64_12.dll", four_mib as usize);
        let packed = std::fs::metadata(&tgz).unwrap().len();
        let needs = unpack_needs(&tgz).unwrap();
        assert!(needs >= four_mib + UNPACK_MARGIN, "at least the files it holds plus the margin: {needs}");
        assert!(needs <= four_mib + UNPACK_MARGIN + (64 << 10), "and no more than tar's own headers and padding: {needs}");
        assert!(packed < four_mib, "a compressed archive is smaller than what it unpacks to ({packed} bytes)");

        let zip = t.path().join("polystrata-engine.zip");
        a_zip_with(&zip, "strata-poly.exe", four_mib as usize);
        let zlen = std::fs::metadata(&zip).unwrap().len();
        assert_eq!(unpack_needs(&zip).unwrap(), zlen * 2 + UNPACK_MARGIN);
    }

    #[test]
    fn a_drive_that_cannot_hold_the_unpacked_engine_is_refused_with_the_numbers_and_nothing_written() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path());
        let tgz = t.path().join("strata-engine.tar.gz");
        a_tar_gz_with(&tgz, "cublas64_12.dll", 4 << 20);
        let needs = unpack_needs(&tgz).unwrap();
        let e = check_unpack_space_with(&lib, &tgz, "Strata", &|_| Ok(needs - 1)).unwrap_err();
        let msg = e.to_string();
        assert!(matches!(e, Error::Unsupported(_)), "{msg}");
        assert!(msg.contains("Not enough free space") && msg.contains("GB needed") && msg.contains("GB free"), "{msg}");
        assert!(msg.contains("Strata") && msg.contains("unpacked"), "the message says what the space is for: {msg}");
        // exactly what it needs is enough, and nothing is asked of the free space of another drive than the library's
        check_unpack_space_with(&lib, &tgz, "Strata", &|_| Ok(needs)).unwrap();
        let asked = std::cell::RefCell::new(PathBuf::new());
        let probe = |p: &Path| {
            *asked.borrow_mut() = p.to_path_buf();
            Ok(u64::MAX)
        };
        check_unpack_space_with(&lib, &tgz, "Strata", &probe).unwrap();
        assert_eq!(asked.into_inner(), lib.root(), "the space of the library's drive is the one that counts");
        // and the drive is the one the unpacking writes to: nothing has been unpacked yet
        assert!(!lib.engines_dir(EngineId::Strata).exists());
    }

    // ---- moving a finished engine folder into place (issue #361) ----

    use plinth_core::msg::{Code, HasCode};

    /// Writes the test archive where the downloader would have put the verified asset; nothing leaves the machine.
    struct FakeArchive(Vec<u8>);
    impl Downloader for FakeArchive {
        fn download(&self, req: &DownloadRequest, _: &dyn Progress) -> Result<()> {
            std::fs::create_dir_all(req.dest.parent().unwrap()).unwrap();
            std::fs::write(&req.dest, &self.0).unwrap();
            Ok(())
        }
    }

    /// A PolyStrata-shaped zip: the engine, its companion files and one file a real handle can hold open.
    fn a_poly_engine_zip() -> Vec<u8> {
        use std::io::Write;
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let o = zip::write::SimpleFileOptions::default();
        for (name, body) in [
            ("strata-poly.exe", &b"fake poly engine"[..]),
            ("strata-vision.exe", &b"fake poly vision"[..]),
            ("held.bin", &b"held by a real handle"[..]),
            ("BUILD.json", &b"{\"version\":\"0.1.66\",\"cuda\":\"13.0\",\"src\":\"abc\"}"[..]),
        ] {
            w.start_file(name, o).unwrap();
            w.write_all(body).unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    fn poly_engine_asset() -> Asset {
        Asset {
            name: "test-poly-engine.zip",
            url: "https://example.invalid/test-poly-engine.zip",
            size: 1,
            sha256: "0000000000000000000000000000000000000000000000000000000000000000",
        }
    }

    fn poly_engine_meta() -> BuildMeta {
        BuildMeta {
            build: BuildRef { engine: EngineId::Polystrata, version: "0.1.66".into(), backend: Backend::Cuda13 },
            commit: Some("abc".into()),
            server_exe_rel: PathBuf::from("strata-poly.exe"),
            linked_components: vec![],
            external_components: vec![],
            library_components: vec![],
            imported_from: PathBuf::new(),
        }
    }

    /// Runs the real `install_engine_files` path with a tiny zip, the real `extract_zip` and this machine's disk
    /// checks. Downloads are written by `FakeArchive` to the library's own downloads folder; nothing runs and no
    /// network or model is touched.
    fn install_poly_engine<F>(lib: &Library, archive_bytes: &[u8], finish: F) -> Result<InstalledBuild>
    where
        F: Fn(&Path) -> Result<(BuildMeta, String)>,
    {
        let sink = crate::adapter::NoProgress;
        install_poly_engine_with_sink(lib, archive_bytes, &sink, finish)
    }

    fn install_poly_engine_with_sink<F>(lib: &Library, archive_bytes: &[u8], sink: &dyn Progress, finish: F) -> Result<InstalledBuild>
    where
        F: Fn(&Path) -> Result<(BuildMeta, String)>,
    {
        let dl = FakeArchive(archive_bytes.to_vec());
        let ctx = Ctx { lib, dl: &dl, sink, budget: None, mirrors: EngineMirrors::none() };
        let asset = poly_engine_asset();
        let upstream = crate::build_manifest::Upstream::pinned("test/polystrata", "v0.1.66", std::slice::from_ref(&asset));
        let unpack = |archive: &Path, staging: &Path| {
            extract::extract_zip(archive, staging, &|n| Some(PathBuf::from(n)), "unpack polystrata engine", sink, None).map(|_| ())
        };
        install_engine_files(&ctx, EngineId::Polystrata, &asset, upstream, &unpack, &finish)
    }

    struct CancelSink(std::sync::Arc<std::sync::atomic::AtomicBool>);
    impl Progress for CancelSink {
        fn event(&self, _: crate::adapter::ProgressEvent) {}
        fn cancelled(&self) -> bool {
            self.0.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    /// A deterministic gate for the final-move cancellation tests, with no timed fixture sleeps.
    ///
    /// The fixture opens a real file handle before the final move. Once the finish/body step arms this
    /// sink, poll 6 is the first poll inside the retry pause after the first move attempt failed (two
    /// checks after the body, the replace entry, the first attempt, and the after-failure check). The
    /// `before_cancel` action runs there, then the fixture thread records the cancellation instant,
    /// sets the flag and drops the handle before acknowledging. The sink waits for that acknowledgement
    /// and returns false, so the production pause still runs its normal bounded wait before the next
    /// poll observes cancellation. `last_poll_at` is diagnostic only (the last cancellation poll the
    /// sink saw, not a call return); each test separately captures the actual install/build call return
    /// time immediately after the call returns and checks that set-to-call-return latency.
    #[cfg(windows)]
    struct WaitCancelSink {
        cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
        armed: std::sync::atomic::AtomicBool,
        polls: std::sync::atomic::AtomicUsize,
        triggered: std::sync::atomic::AtomicBool,
        trigger: std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>>,
        cancel_ack: std::sync::Mutex<Option<std::sync::mpsc::Receiver<std::time::Instant>>>,
        set_at: std::sync::Mutex<Option<std::time::Instant>>,
        last_poll_at: std::sync::Mutex<Option<std::time::Instant>>,
        before_cancel: Box<dyn Fn() + Send + Sync>,
    }

    #[cfg(windows)]
    impl WaitCancelSink {
        fn new(before_cancel: impl Fn() + Send + Sync + 'static) -> (
            Self,
            std::sync::mpsc::Receiver<()>,
            std::sync::mpsc::Sender<std::time::Instant>,
        ) {
            let (trigger_tx, trigger_rx) = std::sync::mpsc::channel();
            let (cancel_tx, cancel_rx) = std::sync::mpsc::channel();
            (
                Self {
                    cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
                    armed: std::sync::atomic::AtomicBool::new(false),
                    polls: std::sync::atomic::AtomicUsize::new(0),
                    triggered: std::sync::atomic::AtomicBool::new(false),
                    trigger: std::sync::Mutex::new(Some(trigger_tx)),
                    cancel_ack: std::sync::Mutex::new(Some(cancel_rx)),
                    set_at: std::sync::Mutex::new(None),
                    last_poll_at: std::sync::Mutex::new(None),
                    before_cancel: Box::new(before_cancel),
                },
                trigger_rx,
                cancel_tx,
            )
        }

        fn arm(&self) {
            use std::sync::atomic::Ordering;
            self.polls.store(0, Ordering::SeqCst);
            self.armed.store(true, Ordering::SeqCst);
        }

        fn set_at(&self) -> std::time::Instant {
            self.set_at.lock().unwrap().expect("cancellation instant was recorded")
        }

        fn last_poll_at(&self) -> std::time::Instant {
            self.last_poll_at.lock().unwrap().expect("cancellation poll was observed")
        }
    }

    #[cfg(windows)]
    impl Progress for WaitCancelSink {
        fn event(&self, _: crate::adapter::ProgressEvent) {}
        fn cancelled(&self) -> bool {
            use std::sync::atomic::Ordering;
            if !self.armed.load(Ordering::SeqCst) {
                return self.cancel.load(Ordering::SeqCst);
            }
            if self.cancel.load(Ordering::SeqCst) {
                *self.last_poll_at.lock().unwrap() = Some(std::time::Instant::now());
                return true;
            }
            let poll = self.polls.fetch_add(1, Ordering::SeqCst) + 1;
            if poll == 6 && !self.triggered.swap(true, Ordering::SeqCst) {
                (self.before_cancel)();
                self.trigger.lock().unwrap().as_ref().expect("cancel trigger").send(()).unwrap();
                let set_at = self.cancel_ack.lock().unwrap().as_ref().expect("cancel acknowledgement").recv().unwrap();
                *self.set_at.lock().unwrap() = Some(set_at);
            }
            false
        }
    }

    /// Bound for fixture handshakes only; normal synchronization is event-driven, not a fixed wait.
    #[cfg(windows)]
    const RETRY_GATE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

    /// Creates the competing target only at the first retry pause after the first move attempt failed.
    ///
    /// `poll == 6` is a dependency on the current production call chain after `arm()`: the check after
    /// the finish/body step, the check before replacement, `replace_into_place_when`'s entry check, the
    /// retry loop's pre-attempt check, its post-failure check, then the first `wait_or_cancel` poll in
    /// the first retry pause. That pause is only entered after the first move failed as in-use. If the
    /// chain changes, the gate fails the OS183 assertion (early target becomes Unsupported at precheck)
    /// or never fires; every handshake has a five-second bound and the join guard cleans up the holder,
    /// so the failure is bounded rather than hanging.
    #[cfg(windows)]
    struct WaitRetryTargetSink {
        armed: std::sync::atomic::AtomicBool,
        polls: std::sync::atomic::AtomicUsize,
        triggered: std::sync::atomic::AtomicBool,
        target: PathBuf,
        trigger: std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>>,
        released: std::sync::Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    }

    #[cfg(windows)]
    impl WaitRetryTargetSink {
        fn new(target: PathBuf) -> (
            Self,
            std::sync::mpsc::Receiver<()>,
            std::sync::mpsc::Sender<()>,
        ) {
            let (trigger_tx, trigger_rx) = std::sync::mpsc::channel();
            let (released_tx, released_rx) = std::sync::mpsc::channel();
            (
                Self {
                    armed: std::sync::atomic::AtomicBool::new(false),
                    polls: std::sync::atomic::AtomicUsize::new(0),
                    triggered: std::sync::atomic::AtomicBool::new(false),
                    target,
                    trigger: std::sync::Mutex::new(Some(trigger_tx)),
                    released: std::sync::Mutex::new(Some(released_rx)),
                },
                trigger_rx,
                released_tx,
            )
        }

        fn arm(&self) {
            use std::sync::atomic::Ordering;
            self.polls.store(0, Ordering::SeqCst);
            self.armed.store(true, Ordering::SeqCst);
        }

        fn triggered(&self) -> bool {
            self.triggered.load(std::sync::atomic::Ordering::SeqCst)
        }

        /// Lets the holder leave if the install returned before the gate fired.
        fn release_if_untriggered(&self) {
            if self.triggered.swap(true, std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            if let Some(tx) = self.trigger.lock().unwrap().as_ref() {
                let _ = tx.send(());
            }
            if let Some(rx) = self.released.lock().unwrap().as_ref() {
                let _ = rx.recv_timeout(RETRY_GATE_TIMEOUT);
            }
        }
    }

    #[cfg(windows)]
    impl Progress for WaitRetryTargetSink {
        fn event(&self, _: crate::adapter::ProgressEvent) {}
        fn cancelled(&self) -> bool {
            use std::sync::atomic::Ordering;
            if !self.armed.load(Ordering::SeqCst) {
                return false;
            }
            let poll = self.polls.fetch_add(1, Ordering::SeqCst) + 1;
            if poll == 6 && !self.triggered.swap(true, Ordering::SeqCst) {
                std::fs::create_dir_all(&self.target).expect("create competing target");
                std::fs::write(self.target.join("concurrent.txt"), b"keep").expect("write competing target");
                self.trigger.lock().unwrap().as_ref().expect("retry target trigger").send(()).expect("fixture thread is waiting for the gate");
                self.released.lock().unwrap().as_ref().expect("fixture release acknowledgement").recv_timeout(RETRY_GATE_TIMEOUT).expect("fixture handle was not released after the first failed move");
            }
            false
        }
    }

    /// Joins a fixture thread on normal exit and on panic unwinding, so no fixture stays blocked.
    #[cfg(windows)]
    struct JoinOnDrop(Option<std::thread::JoinHandle<()>>);

    #[cfg(windows)]
    impl JoinOnDrop {
        fn new(handle: std::thread::JoinHandle<()>) -> Self {
            Self(Some(handle))
        }

        fn join(mut self) {
            if let Some(handle) = self.0.take() {
                handle.join().expect("fixture thread failed");
            }
        }
    }

    #[cfg(windows)]
    impl Drop for JoinOnDrop {
        fn drop(&mut self) {
            if let Some(handle) = self.0.take() {
                let _ = handle.join();
            }
        }
    }

    /// Simulates a cancel request that is already true as soon as the final folder has appeared: a move that
    /// succeeded must still be reported as success, never converted to a cancellation afterwards.
    struct AfterMoveSink(PathBuf);
    impl Progress for AfterMoveSink {
        fn event(&self, _: crate::adapter::ProgressEvent) {}
        fn cancelled(&self) -> bool {
            self.0.exists()
        }
    }

    fn poly_dest(lib: &Library) -> PathBuf {
        lib.engines_dir(EngineId::Polystrata).join("0.1.66-cuda13")
    }

    #[test]
    fn a_poly_engine_install_unpacks_and_moves_without_a_lock() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let zip = a_poly_engine_zip();
        let done = install_poly_engine(&lib, &zip, |staging| {
            assert!(staging.join("strata-poly.exe").is_file(), "the archive was unpacked before the move");
            Ok((poly_engine_meta(), "0.1.66-cuda13".into()))
        })
        .unwrap();
        let dest = poly_dest(&lib);
        assert_eq!(done.root, dest);
        assert_eq!(std::fs::read(dest.join("strata-poly.exe")).unwrap(), b"fake poly engine");
        assert!(dest.join("engine.json").is_file() && dest.join("BUILD.json").is_file());
        assert!(!lib.engines_dir(EngineId::Polystrata).join(".installing").exists(), "the staging folder is gone after the move");
        assert!(!lib.downloads_dir().join("test-poly-engine.zip").exists(), "the archive is removed only after a completed move");
    }

    #[test]
    fn a_poly_engine_install_replaces_an_existing_target_after_the_new_build_is_checked() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let dest = poly_dest(&lib);
        mark_owned_incomplete_engine_target(&dest);
        std::fs::write(dest.join("old.txt"), b"old").unwrap();
        let done = install_poly_engine(&lib, &a_poly_engine_zip(), |_| Ok((poly_engine_meta(), "0.1.66-cuda13".into()))).unwrap();
        assert_eq!(done.root, dest);
        assert!(dest.join("strata-poly.exe").is_file());
        assert!(!dest.join("old.txt").exists(), "an existing target folder is replaced by the checked build");
        assert!(!lib.engines_dir(EngineId::Polystrata).join(".installing").exists());
    }

    #[test]
    fn a_bad_archive_fails_at_unpack_and_keeps_the_target_and_cleans_staging() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let dest = poly_dest(&lib);
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join("old.txt"), b"old").unwrap();
        let err = install_poly_engine(&lib, b"not a zip", |_| Ok((poly_engine_meta(), "0.1.66-cuda13".into()))).unwrap_err();
        let archive = lib.downloads_dir().join("test-poly-engine.zip");
        match &err {
            Error::Archive { archive: got, reason } => {
                assert_eq!(got, &archive);
                assert!(!reason.is_empty());
            }
            other => panic!("expected an archive error at unpack, got {other:?}"),
        }
        let c = err.coded();
        assert_eq!(c.code, Code::ArchiveUnreadable);
        assert_eq!(c.params["archive"], archive.to_string_lossy().to_string());
        assert_eq!(std::fs::read(dest.join("old.txt")).unwrap(), b"old", "unpack failed before the target was touched");
        assert!(!lib.engines_dir(EngineId::Polystrata).join(".installing").exists(), "the unfinished staging is cleaned");
        assert!(archive.is_file(), "a failed unpack keeps the archive for the retry");
    }

    #[cfg(windows)]
    #[test]
    fn a_held_existing_target_stops_before_the_switch_and_keeps_path_and_error() {
        use std::os::windows::fs::OpenOptionsExt;
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let dest = poly_dest(&lib);
        mark_owned_incomplete_engine_target(&dest);
        let held = dest.join("old.bin");
        std::fs::write(&held, b"old").unwrap();
        let _hold = std::fs::OpenOptions::new().read(true).share_mode(0).open(&held).unwrap();
        let err = install_poly_engine(&lib, &a_poly_engine_zip(), |_| Ok((poly_engine_meta(), "0.1.66-cuda13".into()))).unwrap_err();
        match &err {
            Error::InstallMoveAside { path, os_error, source } => {
                assert_eq!(path, &dest);
                assert_eq!(*os_error, Some(5), "moving the held target aside keeps Windows' own error number");
                assert!(source.to_string().contains("Another program still has files in it open"), "{source}");
            }
            other => panic!("expected the held existing target to refuse parking, got {other:?}"),
        }
        let c = err.coded();
        assert_eq!(c.code, Code::EngineInstallMoveFailed);
        assert_eq!(c.params["path"], dest.to_string_lossy().to_string());
        assert_eq!(c.params["os_error"], "5");
        let detail = c.params["detail"].as_str().unwrap();
        assert!(detail.contains("os error 5") && detail.contains("Another program still has files in it open"), "{detail}");
        assert!(!c.english().contains("No permission to write here"), "misleading permission prompt: {}", c.english());
        assert!(held.is_file(), "the held target stays where it was");
        assert!(!dest.join("strata-poly.exe").exists(), "no new build was placed over the held target");
        assert!(!lib.engines_dir(EngineId::Polystrata).join(".installing").exists(), "the new staging folder is cleaned");
    }

    #[cfg(windows)]
    #[test]
    fn a_short_lived_handle_on_the_staging_folder_is_waited_for_and_the_install_finishes() {
        use std::os::windows::fs::OpenOptionsExt;
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let zip = a_poly_engine_zip();
        let t0 = std::time::Instant::now();
        let done = install_poly_engine(&lib, &zip, |staging| {
            // A real handle that still allows readers (FILE_SHARE_READ | WRITE | DELETE), as a scanner's handle
            // does: the manifest can read the folder, but Windows still refuses to move a folder with an open file.
            let held = std::fs::OpenOptions::new().read(true).share_mode(7).open(staging.join("held.bin")).unwrap();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(300));
                drop(held);
            });
            Ok((poly_engine_meta(), "0.1.66-cuda13".into()))
        })
        .unwrap();
        let waited = t0.elapsed();
        assert!(waited >= std::time::Duration::from_millis(200), "the move did not wait for the transient handle: {waited:?}");
        let dest = poly_dest(&lib);
        assert_eq!(done.root, dest);
        assert!(dest.join("held.bin").is_file() && dest.join("strata-poly.exe").is_file());
        assert!(!lib.engines_dir(EngineId::Polystrata).join(".installing").exists());
    }

    #[cfg(windows)]
    #[test]
    fn a_persistent_handle_fails_with_in_use_details_and_no_permission_prompt() {
        use std::os::windows::fs::OpenOptionsExt;
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let zip = a_poly_engine_zip();
        let dest = poly_dest(&lib);
        let held: std::sync::Mutex<Option<std::fs::File>> = std::sync::Mutex::new(None);
        let t0 = std::time::Instant::now();
        let err = install_poly_engine(&lib, &zip, |staging| {
            let f = std::fs::OpenOptions::new().read(true).share_mode(7).open(staging.join("held.bin")).unwrap();
            *held.lock().unwrap() = Some(f);
            Ok((poly_engine_meta(), "0.1.66-cuda13".into()))
        })
        .unwrap_err();
        let waited = t0.elapsed();
        assert!(waited >= std::time::Duration::from_secs(4), "the bounded wait was not spent: {waited:?}");
        assert!(waited < std::time::Duration::from_secs(12), "the bounded wait did not end: {waited:?}");
        let staging = lib.engines_dir(EngineId::Polystrata).join(".installing");
        match &err {
            Error::InstallMove { operation, from, to, os_error, source } => {
                assert_eq!(*operation, "move the engine build into place");
                assert_eq!(from, &staging);
                assert_eq!(to, &dest);
                assert_eq!(*os_error, Some(5));
                assert!(source.to_string().contains("os error 5"), "{source}");
                assert!(source.to_string().contains("Another program still has files in it open"), "{source}");
            }
            other => panic!("expected the move to fail, got {other:?}"),
        }
        let c = err.coded();
        assert_eq!(c.code, Code::EngineInstallMoveFailed);
        assert_eq!(c.params["path"], dest.to_string_lossy().to_string());
        assert_eq!(c.params["operation"], "move the engine build into place");
        assert_eq!(c.params["os_error"], "5");
        let detail = c.params["detail"].as_str().unwrap();
        assert!(detail.contains("os error 5") && detail.contains("Another program still has files in it open"), "{detail}");
        let en = c.english();
        assert!(en.contains("Could not put the engine files in place") && en.contains(&dest.to_string_lossy().to_string()), "{en}");
        assert!(en.contains("Another program still has files in it open"), "{en}");
        assert!(!en.contains("No permission to write here") && !en.contains("folder of your own"), "misleading permission prompt: {en}");
        assert!(c.missing().is_empty(), "{:?}", c.missing());
        assert!(!dest.exists(), "nothing may be published at the final name after a failed move");

        // Let go of the handle: the next attempt cleans the abandoned staging folder and succeeds.
        drop(held.lock().unwrap().take());
        let done = install_poly_engine(&lib, &zip, |_| Ok((poly_engine_meta(), "0.1.66-cuda13".into()))).unwrap();
        assert_eq!(done.root, dest);
        assert!(dest.join("strata-poly.exe").is_file());
        assert!(!staging.exists());
    }

    #[cfg(windows)]
    #[test]
    fn a_concurrent_target_created_during_the_wait_is_not_overwritten() {
        use std::os::windows::fs::OpenOptionsExt;
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let zip = a_poly_engine_zip();
        let dest = poly_dest(&lib);
        let (sink, trigger_rx, released_tx) = WaitRetryTargetSink::new(dest.clone());
        let (held_tx, held_rx) = std::sync::mpsc::channel();
        let holder = JoinOnDrop::new(std::thread::spawn(move || {
            let held = held_rx.recv_timeout(RETRY_GATE_TIMEOUT).expect("fixture handle was not opened");
            trigger_rx.recv_timeout(RETRY_GATE_TIMEOUT).expect("retry gate was not reached");
            drop(held);
            released_tx.send(()).expect("retry gate stopped waiting for the release");
        }));
        let t0 = std::time::Instant::now();
        let res = install_poly_engine_with_sink(&lib, &zip, &sink, |staging| {
            let held = std::fs::OpenOptions::new().read(true).share_mode(7).open(staging.join("held.bin")).unwrap();
            held_tx.send(held).expect("fixture thread is waiting for the handle");
            sink.arm();
            Ok((poly_engine_meta(), "0.1.66-cuda13".into()))
        });
        let waited = t0.elapsed();
        let gate_fired = sink.triggered();
        sink.release_if_untriggered();
        holder.join();
        assert!(waited < std::time::Duration::from_secs(3), "an existing target is refused at once, not retried like a lock: {waited:?}");
        assert!(gate_fired, "the competing target was not created at the first retry pause after the first failed move");
        let err = match res {
            Err(err) => err,
            Ok(_) => panic!("expected the concurrent target to refuse the move, got Ok"),
        };
        match &err {
            Error::InstallMove { operation, to, os_error, source, .. } => {
                assert_eq!(*operation, "move the engine build into place");
                assert_eq!(to, &dest);
                assert_eq!(*os_error, Some(183));
                assert!(source.to_string().contains("os error 183"), "{source}");
            }
            other => panic!("expected the concurrent target to refuse the move, got {other:?}"),
        }
        let c = err.coded();
        assert_eq!(c.code, Code::EngineInstallMoveFailed);
        assert_eq!(c.params["path"], dest.to_string_lossy().to_string());
        assert_eq!(c.params["operation"], "move the engine build into place");
        assert_eq!(c.params["os_error"], "183");
        assert_eq!(std::fs::read(dest.join("concurrent.txt")).unwrap(), b"keep", "the concurrent target was overwritten or deleted");
        assert!(!dest.join("strata-poly.exe").exists(), "the new staging was moved over the concurrent target");
        assert!(!lib.engines_dir(EngineId::Polystrata).join(".installing").exists(), "the new staging is cleaned");
    }

    #[test]
    fn a_non_retryable_move_failure_keeps_its_error_code_path_and_operation() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("src");
        std::fs::create_dir(&src).unwrap();
        std::fs::write(src.join("new.txt"), b"new").unwrap();
        let dest = t.path().join("missing-parent").join("dest");
        let t0 = std::time::Instant::now();
        let err = move_into_place("move the engine build into place", &src, &dest).unwrap_err();
        assert!(t0.elapsed() < std::time::Duration::from_secs(1), "a missing parent is not a lock");
        let os_code = match &err {
            Error::InstallMove { operation, from, to, os_error, source } => {
                assert_eq!(*operation, "move the engine build into place");
                assert_eq!(from, &src);
                assert_eq!(to, &dest);
                assert!(source.to_string().contains(&format!("os error {}", os_error.unwrap())), "{source}");
                os_error.unwrap()
            }
            other => panic!("expected a move error, got {other:?}"),
        };
        let c = err.coded();
        assert_eq!(c.code, Code::EngineInstallMoveFailed);
        assert_eq!(c.params["path"], dest.to_string_lossy().to_string());
        assert_eq!(c.params["operation"], "move the engine build into place");
        assert_eq!(c.params["os_error"], os_code.to_string());
        assert!(src.join("new.txt").is_file(), "the source folder is untouched by a failed move");
        assert!(!dest.exists());
    }

    #[cfg(windows)]
    #[test]
    fn a_poly_engine_install_moves_to_a_new_long_path_destination() {
        let t = tempfile::tempdir().unwrap();
        let mut long = t.path().join("long-library");
        for i in 0..8 {
            long.push(format!("segment-{i}-{}", "x".repeat(24)));
        }
        std::fs::create_dir_all(&long).unwrap();
        let lib = Library::new(long.join("lib"));
        let done = install_poly_engine(&lib, &a_poly_engine_zip(), |_| Ok((poly_engine_meta(), "0.1.66-cuda13".into()))).unwrap();
        let dest = poly_dest(&lib);
        assert!(dest.as_os_str().len() > 260, "the destination must be a long Windows path: {}", dest.display());
        assert_eq!(done.root, dest);
        assert!(dest.join("strata-poly.exe").is_file());
        assert!(!lib.engines_dir(EngineId::Polystrata).join(".installing").exists());
    }

    #[cfg(windows)]
    #[test]
    fn a_component_install_also_waits_for_a_short_lived_handle_on_its_partial_folder() {
        use std::os::windows::fs::OpenOptionsExt;
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let dl = FakeArchive(Vec::new());
        let sink = crate::adapter::NoProgress;
        let ctx = Ctx { lib: &lib, dl: &dl, sink: &sink, budget: None, mirrors: EngineMirrors::none() };
        let t0 = std::time::Instant::now();
        let dir = build_component(&ctx, Component::PolyCuda, &|partial| {
            let held = partial.join("held.bin");
            std::fs::write(&held, b"held").unwrap();
            let f = std::fs::OpenOptions::new().read(true).share_mode(0).open(&held).unwrap();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(300));
                drop(f);
            });
            Ok(())
        })
        .unwrap();
        let waited = t0.elapsed();
        assert!(waited >= std::time::Duration::from_millis(200), "the component move did not wait for the transient handle: {waited:?}");
        assert_eq!(dir, component_dir(&lib, Component::PolyCuda));
        assert!(dir.join(RECEIPT).is_file() && dir.join("held.bin").is_file());
        let partial = PathBuf::from(format!("{}.partial", dir.display()));
        assert!(!partial.exists());
    }

    #[cfg(windows)]
    #[test]
    fn a_cancel_during_the_final_move_wait_stops_without_publishing_and_keeps_the_archive() {
        use std::os::windows::fs::OpenOptionsExt;
        use std::sync::atomic::Ordering;
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let zip = a_poly_engine_zip();
        let dest = poly_dest(&lib);
        let staging = lib.engines_dir(EngineId::Polystrata).join(".installing");
        std::fs::create_dir_all(staging.parent().unwrap()).unwrap();
        std::fs::write(staging.parent().unwrap().join("sibling.txt"), b"keep").unwrap();
        let (sink, trigger_rx, cancel_tx) = WaitCancelSink::new(|| {});
        let cancel_thread = sink.cancel.clone();
        let (held_tx, held_rx) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            let held = held_rx.recv().unwrap();
            trigger_rx.recv().unwrap();
            let set_at = std::time::Instant::now();
            cancel_thread.store(true, Ordering::SeqCst);
            drop(held);
            cancel_tx.send(set_at).unwrap();
        });
        let t0 = std::time::Instant::now();
        let res = install_poly_engine_with_sink(&lib, &zip, &sink, |staging_now| {
            let held = std::fs::OpenOptions::new().read(true).share_mode(7).open(staging_now.join("held.bin")).unwrap();
            held_tx.send(held).unwrap();
            sink.arm();
            Ok((poly_engine_meta(), "0.1.66-cuda13".into()))
        });
        let call_returned_at = std::time::Instant::now();
        let elapsed = t0.elapsed();
        match &res {
            Err(Error::Cancelled) => {}
            other => panic!("expected cancellation during the final move wait, got {other:?}"),
        }
        let set_at = sink.set_at();
        let poll_latency = sink.last_poll_at().duration_since(set_at);
        let return_latency = call_returned_at.duration_since(set_at);
        assert!(
            return_latency < std::time::Duration::from_millis(450),
            "cancellation did not return from the install promptly: set-to-last-poll {poll_latency:?}, set-to-call-return {return_latency:?}, whole {elapsed:?}"
        );
        assert!(elapsed < std::time::Duration::from_millis(450), "cancellation did not finish the whole call promptly: set-to-last-poll {poll_latency:?}, set-to-call-return {return_latency:?}, whole {elapsed:?}");
        eprintln!("cancellation timing: set-to-last-poll={poll_latency:?}, set-to-call-return={return_latency:?}, whole={elapsed:?}");
        assert!(!dest.exists(), "nothing may be published after cancellation");
        assert!(lib.downloads_dir().join("test-poly-engine.zip").is_file(), "the archive is kept for a retry after cancellation");
        assert_eq!(std::fs::read(staging.parent().unwrap().join("sibling.txt")).unwrap(), b"keep", "cleanup touched something outside our staging");
        holder.join().unwrap();
        assert!(!staging.exists(), "the cancelled staging is cleaned after the handle is released");
        assert!(!dest.exists());
        let done = install_poly_engine(&lib, &zip, |_| Ok((poly_engine_meta(), "0.1.66-cuda13".into()))).unwrap();
        assert_eq!(done.root, dest);
        assert!(dest.join("strata-poly.exe").is_file() && !staging.exists());
        assert!(!lib.downloads_dir().join("test-poly-engine.zip").exists());
    }

    #[test]
    fn a_cancel_before_the_final_move_keeps_an_existing_target_and_cleans_its_partial() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let cancel = Arc::new(AtomicBool::new(false));
        let sink = CancelSink(cancel.clone());
        let dl = FakeArchive(Vec::new());
        let ctx = Ctx { lib: &lib, dl: &dl, sink: &sink, budget: None, mirrors: EngineMirrors::none() };
        let dest = component_dir(&lib, Component::PolyCuda);
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join("keep.txt"), b"keep").unwrap();
        let cancel_in_body = cancel.clone();
        let err = build_component(&ctx, Component::PolyCuda, &|partial| {
            std::fs::write(partial.join("held.bin"), b"new").unwrap();
            cancel_in_body.store(true, Ordering::SeqCst);
            Ok(())
        })
        .unwrap_err();
        assert!(matches!(err, Error::Cancelled), "expected Cancelled, got {err:?}");
        assert_eq!(std::fs::read(dest.join("keep.txt")).unwrap(), b"keep", "cancellation must not delete the existing target");
        assert!(!dest.join("held.bin").exists(), "nothing from the cancelled install may be published");
        let partial = PathBuf::from(format!("{}.partial", dest.display()));
        assert!(!partial.exists(), "only our own partial folder is cleaned");
    }

    #[cfg(windows)]
    #[test]
    fn a_cancel_during_the_retry_wait_keeps_a_competing_target_that_appeared() {
        use std::os::windows::fs::OpenOptionsExt;
        use std::sync::atomic::Ordering;
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let zip = a_poly_engine_zip();
        let dest = poly_dest(&lib);
        let target = dest.clone();
        let (sink, trigger_rx, cancel_tx) = WaitCancelSink::new(move || {
            std::fs::create_dir_all(&target).unwrap();
            std::fs::write(target.join("concurrent.txt"), b"keep").unwrap();
        });
        let cancel_thread = sink.cancel.clone();
        let (held_tx, held_rx) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            let held = held_rx.recv().unwrap();
            trigger_rx.recv().unwrap();
            let set_at = std::time::Instant::now();
            cancel_thread.store(true, Ordering::SeqCst);
            drop(held);
            cancel_tx.send(set_at).unwrap();
        });
        let t0 = std::time::Instant::now();
        let res = install_poly_engine_with_sink(&lib, &zip, &sink, |staging_now| {
            let held = std::fs::OpenOptions::new().read(true).share_mode(7).open(staging_now.join("held.bin")).unwrap();
            held_tx.send(held).unwrap();
            sink.arm();
            Ok((poly_engine_meta(), "0.1.66-cuda13".into()))
        });
        let call_returned_at = std::time::Instant::now();
        let elapsed = t0.elapsed();
        match &res {
            Err(Error::Cancelled) => {}
            other => panic!("expected cancellation, got {other:?}"),
        }
        let set_at = sink.set_at();
        let poll_latency = sink.last_poll_at().duration_since(set_at);
        let return_latency = call_returned_at.duration_since(set_at);
        assert!(
            return_latency < std::time::Duration::from_millis(450),
            "cancellation did not return from the install promptly: set-to-last-poll {poll_latency:?}, set-to-call-return {return_latency:?}, whole {elapsed:?}"
        );
        eprintln!("competing-target cancellation timing: set-to-last-poll={poll_latency:?}, set-to-call-return={return_latency:?}, whole={elapsed:?}");
        holder.join().unwrap();
        assert_eq!(std::fs::read(dest.join("concurrent.txt")).unwrap(), b"keep", "the competing target was replaced or removed");
        assert!(!dest.join("strata-poly.exe").exists(), "the cancelled staging was published");
        assert!(lib.downloads_dir().join("test-poly-engine.zip").is_file(), "the archive is kept after cancellation");
        assert!(!lib.engines_dir(EngineId::Polystrata).join(".installing").exists(), "the cancelled staging is cleaned after the handle is released");
    }

    #[test]
    fn a_cancellation_seen_only_after_the_final_move_does_not_turn_success_into_cancel() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let dest = poly_dest(&lib);
        let sink = AfterMoveSink(dest.clone());
        let done = install_poly_engine_with_sink(&lib, &a_poly_engine_zip(), &sink, |_| Ok((poly_engine_meta(), "0.1.66-cuda13".into()))).unwrap();
        assert_eq!(done.root, dest);
        assert!(dest.join("strata-poly.exe").is_file(), "the completed move stayed published");
        assert!(!lib.downloads_dir().join("test-poly-engine.zip").exists(), "success still cleaned the archive");
        assert!(!lib.engines_dir(EngineId::Polystrata).join(".installing").exists());
    }

    #[cfg(windows)]
    #[test]
    fn a_component_cancel_during_the_final_move_wait_stops_without_publishing() {
        use std::os::windows::fs::OpenOptionsExt;
        use std::sync::atomic::Ordering;
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let (sink, trigger_rx, cancel_tx) = WaitCancelSink::new(|| {});
        let dl = FakeArchive(Vec::new());
        let ctx = Ctx { lib: &lib, dl: &dl, sink: &sink, budget: None, mirrors: EngineMirrors::none() };
        let dest = component_dir(&lib, Component::PolyCuda);
        let partial = PathBuf::from(format!("{}.partial", dest.display()));
        let cancel_thread = sink.cancel.clone();
        let (held_tx, held_rx) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            let held = held_rx.recv().unwrap();
            trigger_rx.recv().unwrap();
            let set_at = std::time::Instant::now();
            cancel_thread.store(true, Ordering::SeqCst);
            drop(held);
            cancel_tx.send(set_at).unwrap();
        });
        let t0 = std::time::Instant::now();
        let res = build_component(&ctx, Component::PolyCuda, &|partial| {
            let held = partial.join("held.bin");
            std::fs::write(&held, b"held").unwrap();
            let f = std::fs::OpenOptions::new().read(true).share_mode(7).open(&held).unwrap();
            held_tx.send(f).unwrap();
            sink.arm();
            Ok(())
        });
        let call_returned_at = std::time::Instant::now();
        let elapsed = t0.elapsed();
        match &res {
            Err(Error::Cancelled) => {}
            other => panic!("expected Cancelled, got {other:?}"),
        }
        let set_at = sink.set_at();
        let poll_latency = sink.last_poll_at().duration_since(set_at);
        let return_latency = call_returned_at.duration_since(set_at);
        assert!(
            return_latency < std::time::Duration::from_millis(450),
            "component cancellation did not return from the call promptly: set-to-last-poll {poll_latency:?}, set-to-call-return {return_latency:?}, whole {elapsed:?}"
        );
        assert!(elapsed < std::time::Duration::from_millis(450), "component cancellation did not finish the whole call promptly: set-to-last-poll {poll_latency:?}, set-to-call-return {return_latency:?}, whole {elapsed:?}");
        eprintln!("component cancellation timing: set-to-last-poll={poll_latency:?}, set-to-call-return={return_latency:?}, whole={elapsed:?}");
        assert!(!dest.exists(), "nothing may be published after component cancellation");
        holder.join().unwrap();
        assert!(!partial.exists(), "the cancelled partial is cleaned after the handle is released");
        sink.cancel.store(false, Ordering::SeqCst);
        let dir = build_component(&ctx, Component::PolyCuda, &|_| Ok(())).unwrap();
        assert_eq!(dir, dest);
        assert!(dest.join(RECEIPT).is_file() && !partial.exists());
    }

    struct CancelWhenMissing(PathBuf);
    impl Progress for CancelWhenMissing {
        fn event(&self, _: crate::adapter::ProgressEvent) {}
        fn cancelled(&self) -> bool {
            !self.0.exists()
        }
    }

    struct CancelWhenFileAppears(PathBuf);
    impl Progress for CancelWhenFileAppears {
        fn event(&self, _: crate::adapter::ProgressEvent) {}
        fn cancelled(&self) -> bool {
            self.0.exists()
        }
    }

    struct CancelAndCompeteSink {
        dest: PathBuf,
        created: std::sync::atomic::AtomicBool,
    }
    impl Progress for CancelAndCompeteSink {
        fn event(&self, _: crate::adapter::ProgressEvent) {}
        fn cancelled(&self) -> bool {
            if self.dest.exists() {
                return false;
            }
            if !self.created.swap(true, std::sync::atomic::Ordering::SeqCst) {
                std::fs::create_dir_all(&self.dest).unwrap();
                std::fs::write(self.dest.join("concurrent.txt"), b"concurrent keep").unwrap();
            }
            true
        }
    }

    struct CachedFixtureDownloader {
        bytes: Vec<u8>,
        writes: std::sync::atomic::AtomicUsize,
        effect: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
    }
    impl CachedFixtureDownloader {
        fn new(bytes: Vec<u8>) -> Self {
            Self { bytes, writes: std::sync::atomic::AtomicUsize::new(0), effect: None }
        }
        fn with_effect(mut self, effect: impl Fn() + Send + Sync + 'static) -> Self {
            self.effect = Some(std::sync::Arc::new(effect));
            self
        }
        fn writes(&self) -> usize {
            self.writes.load(std::sync::atomic::Ordering::SeqCst)
        }
    }
    impl Downloader for CachedFixtureDownloader {
        fn download(&self, req: &DownloadRequest, _: &dyn Progress) -> Result<()> {
            std::fs::create_dir_all(req.dest.parent().unwrap()).unwrap();
            if std::fs::read(&req.dest).is_ok_and(|present| present == self.bytes) {
                return Ok(());
            }
            std::fs::write(&req.dest, &self.bytes).unwrap();
            self.writes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if let Some(effect) = &self.effect {
                effect();
            }
            Ok(())
        }
    }

    /// A test downloader that, after the install precheck has allowed it, hashes/compares the cached
    /// asset before reuse and counts its content reads and rewrites. Its effect mirrors a target
    /// changing during the download for the replacement-boundary tests.
    struct VerifyingCachedDownloader {
        bytes: Vec<u8>,
        reads: std::sync::atomic::AtomicUsize,
        writes: std::sync::atomic::AtomicUsize,
        effect: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
    }
    impl VerifyingCachedDownloader {
        fn new(bytes: Vec<u8>) -> Self {
            Self { bytes, reads: std::sync::atomic::AtomicUsize::new(0), writes: std::sync::atomic::AtomicUsize::new(0), effect: None }
        }
        fn with_effect(mut self, effect: impl Fn() + Send + Sync + 'static) -> Self {
            self.effect = Some(std::sync::Arc::new(effect));
            self
        }
        fn reads(&self) -> usize {
            self.reads.load(std::sync::atomic::Ordering::SeqCst)
        }
        fn writes(&self) -> usize {
            self.writes.load(std::sync::atomic::Ordering::SeqCst)
        }
    }
    impl Downloader for VerifyingCachedDownloader {
        fn download(&self, req: &DownloadRequest, _: &dyn Progress) -> Result<()> {
            std::fs::create_dir_all(req.dest.parent().unwrap()).unwrap();
            #[cfg(test)]
            crate::reparse::testing::note_content_read();
            self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let existing = std::fs::read(&req.dest).ok();
            if existing.as_deref() != Some(self.bytes.as_slice()) {
                std::fs::write(&req.dest, &self.bytes).unwrap();
                self.writes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            if let Some(effect) = &self.effect {
                effect();
            }
            Ok(())
        }
    }

    #[cfg(windows)]
    struct HoldingPartialDownloader {
        bytes: Vec<u8>,
        partial: PathBuf,
        held: std::sync::Mutex<Option<std::fs::File>>,
        effect: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
    }
    #[cfg(windows)]
    impl Downloader for HoldingPartialDownloader {
        fn download(&self, req: &DownloadRequest, _: &dyn Progress) -> Result<()> {
            use std::os::windows::fs::OpenOptionsExt;
            std::fs::create_dir_all(req.dest.parent().unwrap()).unwrap();
            std::fs::write(&req.dest, &self.bytes).unwrap();
            if let Some(effect) = &self.effect {
                effect();
            }
            let mut held = self.held.lock().unwrap();
            if held.is_none() {
                std::fs::create_dir_all(&self.partial).unwrap();
                let marker = self.partial.join("held-marker.bin");
                std::fs::write(&marker, b"held").unwrap();
                *held = Some(std::fs::OpenOptions::new().read(true).share_mode(7).open(&marker).unwrap());
            }
            Ok(())
        }
    }

    fn digest_of(path: &Path) -> String {
        crate::download::sha256_file(path).unwrap()
    }

    fn digest_bytes(bytes: &[u8]) -> String {
        use sha2::{Digest, Sha256};
        hex::encode(Sha256::digest(bytes))
    }

    fn replacement_backups(dest: &Path) -> Vec<PathBuf> {
        let parent = dest.parent().unwrap();
        let name = dest.file_name().unwrap().to_string_lossy().into_owned();
        let hidden = format!(".{name}.replaced-");
        let legacy = format!("{name}.replaced-");
        std::fs::read_dir(parent)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                let n = p.file_name().unwrap().to_string_lossy();
                n.starts_with(&hidden) || n.starts_with(&legacy)
            })
            .collect()
    }

    #[test]
    fn an_existing_engine_target_survives_cancel_at_the_replacement_boundary_and_is_retried() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let dest = poly_dest(&lib);
        mark_owned_incomplete_engine_target(&dest);
        let old_body = b"old engine keep";
        std::fs::write(dest.join("keep.txt"), old_body).unwrap();
        let old_digest = digest_of(&dest.join("keep.txt"));
        let parent = dest.parent().unwrap().to_path_buf();
        std::fs::write(parent.join("sibling.txt"), b"sibling keep").unwrap();
        let zip = a_poly_engine_zip();
        let sink = CancelWhenMissing(dest.clone());

        let err = install_poly_engine_with_sink(&lib, &zip, &sink, |_| Ok((poly_engine_meta(), "0.1.66-cuda13".into()))).unwrap_err();
        assert!(matches!(err, Error::Cancelled), "expected Cancelled at the replacement boundary, got {err:?}");
        assert_eq!(std::fs::read(dest.join("keep.txt")).unwrap(), old_body);
        assert_eq!(digest_of(&dest.join("keep.txt")), old_digest, "the old target's digest must not change on cancellation");
        assert!(!dest.join("strata-poly.exe").exists(), "cancelled replacement must not publish the new engine");
        assert_eq!(std::fs::read(parent.join("sibling.txt")).unwrap(), b"sibling keep", "cleanup must stay inside our own paths");
        assert!(replacement_backups(&dest).is_empty(), "a successful rollback leaves no parked copy behind");
        let archive = lib.downloads_dir().join("test-poly-engine.zip");
        assert_eq!(std::fs::read(&archive).unwrap(), zip, "cancellation keeps the verified archive bytes");
        assert_eq!(digest_of(&archive), digest_bytes(&zip));
        let staging = lib.engines_dir(EngineId::Polystrata).join(".installing");
        assert!(!staging.exists(), "the failed attempt cleans its own staging folder");

        let done = install_poly_engine(&lib, &zip, |_| Ok((poly_engine_meta(), "0.1.66-cuda13".into()))).unwrap();
        assert_eq!(done.root, dest);
        assert_eq!(std::fs::read(dest.join("strata-poly.exe")).unwrap(), b"fake poly engine");
        assert_eq!(digest_of(&dest.join("strata-poly.exe")), digest_bytes(b"fake poly engine"));
        assert!(!dest.join("keep.txt").exists(), "the retry replaces the old folder");
        assert_eq!(std::fs::read(parent.join("sibling.txt")).unwrap(), b"sibling keep");
        assert!(replacement_backups(&dest).is_empty());
        assert!(!staging.exists());
        assert!(!archive.exists(), "only a committed install removes the archive");
    }

    #[cfg(windows)]
    #[test]
    fn a_failed_engine_replacement_restores_the_old_folder_and_keeps_the_archive() {
        use std::os::windows::fs::OpenOptionsExt;
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let dest = poly_dest(&lib);
        mark_owned_incomplete_engine_target(&dest);
        let old_body = b"old engine keep";
        std::fs::write(dest.join("keep.txt"), old_body).unwrap();
        let old_digest = digest_of(&dest.join("keep.txt"));
        let parent = dest.parent().unwrap().to_path_buf();
        std::fs::write(parent.join("sibling.txt"), b"sibling keep").unwrap();
        let zip = a_poly_engine_zip();
        let held: std::sync::Mutex<Option<std::fs::File>> = std::sync::Mutex::new(None);
        let err = install_poly_engine(&lib, &zip, |staging_now| {
            let f = std::fs::OpenOptions::new().read(true).share_mode(7).open(staging_now.join("held.bin")).unwrap();
            *held.lock().unwrap() = Some(f);
            Ok((poly_engine_meta(), "0.1.66-cuda13".into()))
        })
        .unwrap_err();
        match &err {
            Error::InstallMove { to, os_error, .. } => {
                assert_eq!(to, &dest);
                assert_eq!(*os_error, Some(5));
            }
            other => panic!("expected the final move to fail while the staging file is held, got {other:?}"),
        }
        assert_eq!(std::fs::read(dest.join("keep.txt")).unwrap(), old_body);
        assert_eq!(digest_of(&dest.join("keep.txt")), old_digest, "the old target is restored after a failed move");
        assert!(!dest.join("strata-poly.exe").exists());
        assert!(replacement_backups(&dest).is_empty(), "the restored old target is no longer parked");
        assert_eq!(std::fs::read(parent.join("sibling.txt")).unwrap(), b"sibling keep");
        let archive = lib.downloads_dir().join("test-poly-engine.zip");
        assert_eq!(std::fs::read(&archive).unwrap(), zip, "a failed move keeps the archive for a retry");
        assert_eq!(digest_of(&archive), digest_bytes(&zip));
        let staging = lib.engines_dir(EngineId::Polystrata).join(".installing");
        drop(held.lock().unwrap().take());
        let done = install_poly_engine(&lib, &zip, |_| Ok((poly_engine_meta(), "0.1.66-cuda13".into()))).unwrap();
        assert_eq!(done.root, dest);
        assert_eq!(std::fs::read(dest.join("strata-poly.exe")).unwrap(), b"fake poly engine");
        assert!(!dest.join("keep.txt").exists());
        assert!(!staging.exists() && !archive.exists());
        assert!(replacement_backups(&dest).is_empty());
    }

    #[test]
    fn a_cancelled_component_replacement_keeps_old_files_and_its_verified_archive_for_retry() {
        use std::sync::Arc;
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let dest = component_dir(&lib, Component::PolyControl);
        std::fs::create_dir_all(&dest).unwrap();
        let old_body = b"old component keep";
        std::fs::write(dest.join("keep.txt"), old_body).unwrap();
        let old_digest = digest_of(&dest.join("keep.txt"));
        let parent = dest.parent().unwrap().to_path_buf();
        std::fs::write(parent.join("neighbor.txt"), b"neighbor keep").unwrap();
        let zip = a_poly_control_zip();
        let effect_dest = dest.clone();
        let fixture = Arc::new(CachedFixtureDownloader::new(zip.clone()).with_effect(move || {
            write_valid_old_component(&effect_dest, Component::PolyControl);
        }));
        let dl: Arc<dyn Downloader> = fixture.clone();
        let provided = Some(dl);
        let sink = CancelWhenMissing(dest.clone());

        let err = with_ctx(&lib, &provided, &sink, |ctx| install_component(ctx, Component::PolyControl)).unwrap_err();
        assert!(matches!(err, Error::Cancelled), "expected Cancelled at the component replacement boundary, got {err:?}");
        assert_eq!(std::fs::read(dest.join("keep.txt")).unwrap(), old_body);
        assert_eq!(digest_of(&dest.join("keep.txt")), old_digest, "the old component digest must survive cancellation");
        assert!(!poly_control_root(&dest).exists(), "cancelled component replacement must not publish the new files");
        assert_eq!(std::fs::read(parent.join("neighbor.txt")).unwrap(), b"neighbor keep");
        assert!(replacement_backups(&dest).is_empty());
        let archive = lib.downloads_dir().join(assets::POLY_CONTROL.name);
        assert_eq!(std::fs::read(&archive).unwrap(), zip, "the downloaded component archive must remain on cancellation");
        assert_eq!(digest_of(&archive), digest_bytes(&zip));
        assert_eq!(fixture.writes(), 1);
        let partial = PathBuf::from(format!("{}.partial", dest.display()));
        assert!(!partial.exists(), "the failed component attempt cleans only its own partial folder");

        let dir = with_ctx(&lib, &provided, &crate::adapter::NoProgress, |ctx| install_component(ctx, Component::PolyControl)).unwrap();
        assert_eq!(dir, dest);
        assert!(receipt_proves(&dest, Component::PolyControl), "the restored receipted component is the installed one a retry finds");
        assert_eq!(std::fs::read(dest.join("keep.txt")).unwrap(), old_body, "the restored component and its files stay in place");
        assert_eq!(std::fs::read(parent.join("neighbor.txt")).unwrap(), b"neighbor keep");
        assert!(replacement_backups(&dest).is_empty());
        assert!(!partial.exists());
        assert_eq!(fixture.writes(), 1);
        assert!(archive.is_file(), "a retry that finds the restored component installed does not drop the kept archive");
    }

    #[cfg(windows)]
    #[test]
    fn a_failed_component_replacement_restores_the_old_folder_and_keeps_the_archive() {
        use std::sync::Arc;
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let dest = component_dir(&lib, Component::PolyControl);
        std::fs::create_dir_all(&dest).unwrap();
        let old_body = b"old component keep";
        std::fs::write(dest.join("keep.txt"), old_body).unwrap();
        let old_digest = digest_of(&dest.join("keep.txt"));
        let zip = a_poly_control_zip();
        let partial = PathBuf::from(format!("{}.partial", dest.display()));
        let effect_dest = dest.clone();
        let fixture = Arc::new(HoldingPartialDownloader {
            bytes: zip.clone(),
            partial: partial.clone(),
            held: std::sync::Mutex::new(None),
            effect: Some(Arc::new(move || write_valid_old_component(&effect_dest, Component::PolyControl))),
        });
        let dl: Arc<dyn Downloader> = fixture.clone();
        let provided = Some(dl);
        let err = with_ctx(&lib, &provided, &crate::adapter::NoProgress, |ctx| install_component(ctx, Component::PolyControl)).unwrap_err();
        match &err {
            Error::InstallMove { to, os_error, .. } => {
                assert_eq!(to, &dest);
                assert_eq!(*os_error, Some(5));
            }
            other => panic!("expected the component move to fail while the partial file is held, got {other:?}"),
        }
        assert_eq!(std::fs::read(dest.join("keep.txt")).unwrap(), old_body);
        assert_eq!(digest_of(&dest.join("keep.txt")), old_digest, "the old component is restored after a failed move");
        assert!(!poly_control_root(&dest).exists());
        assert!(replacement_backups(&dest).is_empty());
        let archive = lib.downloads_dir().join(assets::POLY_CONTROL.name);
        assert_eq!(std::fs::read(&archive).unwrap(), zip, "the component archive is kept after a failed move");
        assert_eq!(digest_of(&archive), digest_bytes(&zip), "the kept archive still has the verified bytes");

        drop(fixture.held.lock().unwrap().take());
        let retry: Arc<dyn Downloader> = Arc::new(CachedFixtureDownloader::new(zip.clone()));
        let dir = with_ctx(&lib, &Some(retry), &crate::adapter::NoProgress, |ctx| install_component(ctx, Component::PolyControl)).unwrap();
        assert_eq!(dir, dest);
        assert!(receipt_proves(&dest, Component::PolyControl));
        assert_eq!(std::fs::read(dest.join("keep.txt")).unwrap(), old_body, "the restored old component is returned instead of being replaced");
        assert!(replacement_backups(&dest).is_empty());
        assert!(archive.is_file(), "the kept archive stays while the restored component is the installed one");
    }

    #[test]
    fn a_blocked_rollback_keeps_the_old_engine_folder_at_a_clear_recovery_path_and_never_overwrites_the_competitor() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let dest = poly_dest(&lib);
        mark_owned_incomplete_engine_target(&dest);
        let old_body = b"old engine keep";
        std::fs::write(dest.join("keep.txt"), old_body).unwrap();
        let old_digest = digest_of(&dest.join("keep.txt"));
        let parent = dest.parent().unwrap().to_path_buf();
        std::fs::write(parent.join("sibling.txt"), b"sibling keep").unwrap();
        let zip = a_poly_engine_zip();
        let sink = CancelAndCompeteSink { dest: dest.clone(), created: std::sync::atomic::AtomicBool::new(false) };
        let err = install_poly_engine_with_sink(&lib, &zip, &sink, |_| Ok((poly_engine_meta(), "0.1.66-cuda13".into()))).unwrap_err();
        let backups = replacement_backups(&dest);
        assert_eq!(backups.len(), 1, "the old target must stay as one recoverable parked copy, got {err:?}");
        let backup = &backups[0];
        assert_eq!(std::fs::read(backup.join("keep.txt")).unwrap(), old_body);
        assert_eq!(digest_of(&backup.join("keep.txt")), old_digest, "the recoverable copy keeps the old digest");
        let message = err.to_string();
        assert!(message.contains(&backup.to_string_lossy().to_string()), "the error must name the recoverable copy {backup:?}: {message}");
        assert!(message.contains("kept"), "the error must say the old folder is kept: {message}");
        let coded = err.coded();
        assert_eq!(coded.code, Code::EngineInstallMoveFailed);
        assert_eq!(coded.params["path"], dest.to_string_lossy().to_string());
        assert!(coded.params["detail"].as_str().unwrap().contains(&backup.to_string_lossy().to_string()), "{coded:?}");
        assert_eq!(std::fs::read(dest.join("concurrent.txt")).unwrap(), b"concurrent keep", "the competing target must not be overwritten");
        assert_eq!(digest_of(&dest.join("concurrent.txt")), digest_bytes(b"concurrent keep"));
        assert!(!dest.join("strata-poly.exe").exists());
        assert_eq!(std::fs::read(parent.join("sibling.txt")).unwrap(), b"sibling keep");
        assert!(!lib.engines_dir(EngineId::Polystrata).join(".installing").exists(), "only our own staging is cleaned");
        let archive = lib.downloads_dir().join("test-poly-engine.zip");
        assert_eq!(std::fs::read(&archive).unwrap(), zip, "the archive remains for a later retry");
        assert_eq!(digest_of(&archive), digest_bytes(&zip));
    }

    #[test]
    fn an_existing_engine_replacement_that_completes_after_cancellation_is_not_reported_as_cancelled() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let dest = poly_dest(&lib);
        mark_owned_incomplete_engine_target(&dest);
        std::fs::write(dest.join("old.txt"), b"old").unwrap();
        let parent = dest.parent().unwrap().to_path_buf();
        std::fs::write(parent.join("sibling.txt"), b"sibling keep").unwrap();
        let zip = a_poly_engine_zip();
        let sink = CancelWhenFileAppears(dest.join("strata-poly.exe"));
        let done = install_poly_engine_with_sink(&lib, &zip, &sink, |_| Ok((poly_engine_meta(), "0.1.66-cuda13".into()))).unwrap();
        assert_eq!(done.root, dest);
        assert_eq!(std::fs::read(dest.join("strata-poly.exe")).unwrap(), b"fake poly engine");
        assert_eq!(digest_of(&dest.join("strata-poly.exe")), digest_bytes(b"fake poly engine"));
        assert!(!dest.join("old.txt").exists());
        assert_eq!(std::fs::read(parent.join("sibling.txt")).unwrap(), b"sibling keep");
        assert!(replacement_backups(&dest).is_empty(), "a completed replacement cleans the parked old folder");
        assert!(!lib.downloads_dir().join("test-poly-engine.zip").exists());
        assert!(!lib.engines_dir(EngineId::Polystrata).join(".installing").exists());
    }

    #[test]
    fn an_existing_component_replacement_that_completes_after_cancellation_is_not_reported_as_cancelled() {
        use std::sync::Arc;
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let dest = component_dir(&lib, Component::PolyControl);
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join("old.txt"), b"old").unwrap();
        let parent = dest.parent().unwrap().to_path_buf();
        std::fs::write(parent.join("neighbor.txt"), b"neighbor keep").unwrap();
        let zip = a_poly_control_zip();
        let effect_dest = dest.clone();
        let fixture = Arc::new(CachedFixtureDownloader::new(zip.clone()).with_effect(move || {
            write_valid_old_component(&effect_dest, Component::PolyControl);
        }));
        let dl: Arc<dyn Downloader> = fixture.clone();
        let provided = Some(dl);
        let sink = CancelWhenFileAppears(poly_control_root(&dest).join("serve").join("server.py"));
        let dir = with_ctx(&lib, &provided, &sink, |ctx| install_component(ctx, Component::PolyControl)).unwrap();
        assert_eq!(dir, dest);
        assert!(receipt_proves(&dest, Component::PolyControl));
        assert_eq!(poly_control_dir(&lib), Some(poly_control_root(&dest)));
        assert!(!dest.join("old.txt").exists());
        assert_eq!(std::fs::read(parent.join("neighbor.txt")).unwrap(), b"neighbor keep");
        assert!(replacement_backups(&dest).is_empty(), "a completed replacement cleans the parked old folder");
        assert!(!lib.downloads_dir().join(assets::POLY_CONTROL.name).exists());
        assert!(!PathBuf::from(format!("{}.partial", dest.display())).exists());
        assert_eq!(fixture.writes(), 1);
    }

    #[test]
    fn a_cancelled_component_first_install_keeps_the_archive_and_retry_reuses_it() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let dest = component_dir(&lib, Component::PolyControl);
        let zip = a_poly_control_zip();
        let cancelled = Arc::new(AtomicBool::new(false));
        let set_cancelled = cancelled.clone();
        let fixture = Arc::new(CachedFixtureDownloader::new(zip.clone()).with_effect(move || {
            set_cancelled.store(true, Ordering::SeqCst);
        }));
        let dl: Arc<dyn Downloader> = fixture.clone();
        let provided = Some(dl);
        let sink = CancelSink(cancelled);
        let err = with_ctx(&lib, &provided, &sink, |ctx| install_component(ctx, Component::PolyControl)).unwrap_err();
        assert!(matches!(err, Error::Cancelled), "expected Cancelled after download, got {err:?}");
        assert!(!dest.exists(), "a cancelled first install publishes nothing");
        let archive = lib.downloads_dir().join(assets::POLY_CONTROL.name);
        assert_eq!(std::fs::read(&archive).unwrap(), zip, "the verified archive stays for the retry");
        assert_eq!(fixture.writes(), 1);
        let partial = PathBuf::from(format!("{}.partial", dest.display()));
        assert!(!partial.exists());

        let dir = with_ctx(&lib, &provided, &crate::adapter::NoProgress, |ctx| install_component(ctx, Component::PolyControl)).unwrap();
        assert_eq!(dir, dest);
        assert!(receipt_proves(&dest, Component::PolyControl));
        assert_eq!(poly_control_dir(&lib), Some(poly_control_root(&dest)));
        assert!(!partial.exists() && !archive.exists());
        assert_eq!(fixture.writes(), 1, "the retry reuses the verified archive without downloading it again");
    }

    #[test]
    fn a_failed_replacement_restores_the_old_folder_when_the_new_move_is_refused() {
        let t = tempfile::tempdir().unwrap();
        let dest = t.path().join("dest");
        mark_owned_incomplete_engine_target(&dest);
        let old_body = b"old keep";
        std::fs::write(dest.join("keep.txt"), old_body).unwrap();
        let old_digest = digest_of(&dest.join("keep.txt"));
        let sibling = t.path().join("sibling.txt");
        std::fs::write(&sibling, b"sibling keep").unwrap();
        let missing_source = t.path().join("missing-source");
        let err = replace_into_place_when("move the test folder into place", &missing_source, &dest, InstallTarget::Engine(EngineId::Polystrata), &|| false).unwrap_err();
        match &err {
            Error::InstallMove { operation, to, .. } => {
                assert_eq!(*operation, "move the test folder into place");
                assert_eq!(to, &dest);
            }
            other => panic!("expected the failed new move error, got {other:?}"),
        }
        assert_eq!(std::fs::read(dest.join("keep.txt")).unwrap(), old_body);
        assert_eq!(digest_of(&dest.join("keep.txt")), old_digest, "the old folder is back after a failed new move");
        assert!(replacement_backups(&dest).is_empty());
        assert_eq!(std::fs::read(&sibling).unwrap(), b"sibling keep");
    }

    #[cfg(windows)]
    #[test]
    fn a_long_existing_engine_path_survives_cancel_and_replaces_on_retry() {
        let t = tempfile::tempdir().unwrap();
        let mut long = t.path().join("long-library");
        for i in 0..8 {
            long.push(format!("segment-{i}-{}", "x".repeat(24)));
        }
        std::fs::create_dir_all(&long).unwrap();
        let lib = Library::new(long.join("lib"));
        let dest = poly_dest(&lib);
        assert!(dest.as_os_str().len() > 260, "the destination must be a long Windows path: {}", dest.display());
        mark_owned_incomplete_engine_target(&dest);
        let old_body = b"long old keep";
        std::fs::write(dest.join("keep.txt"), old_body).unwrap();
        let old_digest = digest_of(&dest.join("keep.txt"));
        let zip = a_poly_engine_zip();
        let sink = CancelWhenMissing(dest.clone());
        let err = install_poly_engine_with_sink(&lib, &zip, &sink, |_| Ok((poly_engine_meta(), "0.1.66-cuda13".into()))).unwrap_err();
        assert!(matches!(err, Error::Cancelled), "{err:?}");
        assert_eq!(std::fs::read(dest.join("keep.txt")).unwrap(), old_body);
        assert_eq!(digest_of(&dest.join("keep.txt")), old_digest);
        assert!(replacement_backups(&dest).is_empty());
        assert!(lib.downloads_dir().join("test-poly-engine.zip").is_file());
        let done = install_poly_engine(&lib, &zip, |_| Ok((poly_engine_meta(), "0.1.66-cuda13".into()))).unwrap();
        assert_eq!(done.root, dest);
        assert_eq!(std::fs::read(dest.join("strata-poly.exe")).unwrap(), b"fake poly engine");
        assert!(!dest.join("keep.txt").exists());
        assert!(replacement_backups(&dest).is_empty());
        assert!(!lib.engines_dir(EngineId::Polystrata).join(".installing").exists());
    }

    #[cfg(windows)]
    #[test]
    fn a_local_dos_device_path_replaces_an_existing_target_and_restores_it_on_failure() {
        let t = tempfile::tempdir().unwrap();
        let abs = std::path::absolute(t.path()).unwrap();
        if !abs.to_string_lossy().starts_with(|c: char| c.is_ascii_alphabetic()) {
            eprintln!("skipping DOS device replacement because tempdir is not on a drive path: {}", abs.display());
            return;
        }
        let b = char::from(92u8);
        let dos = |p: &Path| PathBuf::from(format!("{b}{b}.{b}{}", p.to_string_lossy()));
        let old = abs.join("dest");
        let new = abs.join("new");
        mark_owned_incomplete_engine_target(&old);
        std::fs::write(old.join("keep.txt"), b"old keep").unwrap();
        std::fs::create_dir_all(&new).unwrap();
        std::fs::write(new.join("new.txt"), b"new").unwrap();
        replace_into_place_when("move the test folder into place", &dos(&new), &dos(&old), InstallTarget::Engine(EngineId::Polystrata), &|| false).unwrap();
        assert_eq!(std::fs::read(old.join("new.txt")).unwrap(), b"new");
        assert!(!old.join("keep.txt").exists());
        assert!(!new.exists());
        assert!(replacement_backups(&old).is_empty());

        std::fs::write(old.join("keep.txt"), b"old keep").unwrap();
        mark_owned_incomplete_engine_target(&old);
        let old_digest = digest_of(&old.join("keep.txt"));
        let missing = abs.join("missing-source");
        let err = replace_into_place_when("move the test folder into place", &dos(&missing), &dos(&old), InstallTarget::Engine(EngineId::Polystrata), &|| false).unwrap_err();
        assert!(matches!(err, Error::InstallMove { .. }), "{err:?}");
        assert_eq!(std::fs::read(old.join("keep.txt")).unwrap(), b"old keep");
        assert_eq!(digest_of(&old.join("keep.txt")), old_digest);
        assert!(replacement_backups(&old).is_empty());
    }

    #[test]
    fn a_component_blocked_rollback_keeps_the_old_folder_and_archive_without_overwriting_the_competitor() {
        use std::sync::Arc;
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let dest = component_dir(&lib, Component::PolyControl);
        std::fs::create_dir_all(&dest).unwrap();
        let old_body = b"old component keep";
        std::fs::write(dest.join("keep.txt"), old_body).unwrap();
        let old_digest = digest_of(&dest.join("keep.txt"));
        let parent = dest.parent().unwrap().to_path_buf();
        std::fs::write(parent.join("neighbor.txt"), b"neighbor keep").unwrap();
        let zip = a_poly_control_zip();
        let effect_dest = dest.clone();
        let fixture = Arc::new(CachedFixtureDownloader::new(zip.clone()).with_effect(move || {
            write_valid_old_component(&effect_dest, Component::PolyControl);
        }));
        let dl: Arc<dyn Downloader> = fixture.clone();
        let sink = CancelAndCompeteSink { dest: dest.clone(), created: std::sync::atomic::AtomicBool::new(false) };
        let err = with_ctx(&lib, &Some(dl), &sink, |ctx| install_component(ctx, Component::PolyControl)).unwrap_err();
        let backups = replacement_backups(&dest);
        assert_eq!(backups.len(), 1, "the old component must stay as one recoverable copy, got {err:?}");
        let backup = &backups[0];
        assert!(backup.file_name().unwrap().to_string_lossy().starts_with('.'), "the component recovery copy is dot-prefixed: {}", backup.display());
        assert_eq!(std::fs::read(backup.join("keep.txt")).unwrap(), old_body);
        assert_eq!(digest_of(&backup.join("keep.txt")), old_digest);
        assert!(installed_component(&lib, Component::PolyControl).is_none(), "a recovery copy is not a ready component");
        let message = err.to_string();
        assert!(message.contains(&backup.to_string_lossy().to_string()), "{message}");
        assert!(message.contains("kept"), "{message}");
        assert_eq!(std::fs::read(dest.join("concurrent.txt")).unwrap(), b"concurrent keep");
        assert_eq!(digest_of(&dest.join("concurrent.txt")), digest_bytes(b"concurrent keep"));
        assert!(!poly_control_root(&dest).exists());
        assert_eq!(std::fs::read(parent.join("neighbor.txt")).unwrap(), b"neighbor keep");
        assert!(!PathBuf::from(format!("{}.partial", dest.display())).exists(), "only our own partial is cleaned");
        let archive = lib.downloads_dir().join(assets::POLY_CONTROL.name);
        assert_eq!(std::fs::read(&archive).unwrap(), zip);
        assert_eq!(digest_of(&archive), digest_bytes(&zip));
        assert_eq!(fixture.writes(), 1);
    }
    // ---- round 3 protections: unexpected targets, hidden recovery copies, cache-aware space ----

    #[cfg(unix)]
    fn make_dir_link(link: &Path, target: &Path) -> bool {
        std::os::unix::fs::symlink(target, link).is_ok()
    }

    #[cfg(windows)]
    fn make_dir_link(link: &Path, target: &Path) -> bool {
        if std::os::windows::fs::symlink_dir(target, link).is_ok() {
            return true;
        }
        std::process::Command::new("cmd")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(link)
            .arg(target)
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    fn write_valid_old_engine_build(dest: &Path, version: &str, exe_body: &[u8]) {
        std::fs::create_dir_all(dest).unwrap();
        std::fs::write(dest.join("strata-poly.exe"), exe_body).unwrap();
        let mut meta = poly_engine_meta();
        meta.build.version = version.to_string();
        engine_build::write_engine_json(dest, &meta, InstallMode::Downloaded, true).unwrap();
    }

    fn write_valid_old_component(dest: &Path, c: Component) {
        std::fs::create_dir_all(dest).unwrap();
        component_receipt(dest, c.id(), &c.assets());
    }

    /// An interrupted/damaged Plinth target: its own engine.json is there, the server executable is not, so build
    /// discovery does not list it but the installer can confirm the folder is Plinth's install content.
    fn mark_owned_incomplete_engine_target(dest: &Path) {
        std::fs::create_dir_all(dest).unwrap();
        engine_build::write_engine_json(dest, &poly_engine_meta(), InstallMode::Downloaded, true).unwrap();
    }

    struct EffectDownloader {
        bytes: Vec<u8>,
        effect: Box<dyn Fn() + Send + Sync>,
    }
    impl Downloader for EffectDownloader {
        fn download(&self, req: &DownloadRequest, _: &dyn Progress) -> Result<()> {
            std::fs::create_dir_all(req.dest.parent().unwrap()).unwrap();
            std::fs::write(&req.dest, &self.bytes).unwrap();
            (self.effect)();
            Ok(())
        }
    }

    #[test]
    fn a_regular_file_at_an_engine_destination_is_left_in_place_and_refused() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let dest = poly_dest(&lib);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        let body = b"the person's engine destination file 5f0a";
        std::fs::write(&dest, body).unwrap();
        let zip = a_poly_engine_zip();
        let err = install_poly_engine(&lib, &zip, |_| Ok((poly_engine_meta(), "0.1.66-cuda13".into()))).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains(&dest.to_string_lossy().to_string()), "the refusal names the destination: {msg}");
        assert!(msg.to_lowercase().contains("file") && msg.to_lowercase().contains("left"), "{msg}");
        assert!(dest.is_file(), "the regular file stays at its exact path");
        assert_eq!(std::fs::read(&dest).unwrap(), body);
        assert!(replacement_backups(&dest).is_empty());
        assert!(!dest.join("strata-poly.exe").exists());
        assert!(!lib.engines_dir(EngineId::Polystrata).join(".installing").exists());
    }

    #[test]
    fn a_regular_file_at_a_component_destination_is_left_in_place_and_refused() {
        use std::sync::Arc;
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let dest = component_dir(&lib, Component::PolyControl);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        let body = b"the person's component destination file 8a1c";
        std::fs::write(&dest, body).unwrap();
        let zip = a_poly_control_zip();
        let fixture = Arc::new(CachedFixtureDownloader::new(zip));
        let dl: Arc<dyn Downloader> = fixture;
        let err = with_ctx(&lib, &Some(dl), &crate::adapter::NoProgress, |ctx| install_component(ctx, Component::PolyControl)).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains(&dest.to_string_lossy().to_string()), "{msg}");
        assert!(msg.to_lowercase().contains("file") && msg.to_lowercase().contains("left"), "{msg}");
        assert!(dest.is_file() && std::fs::read(&dest).unwrap() == body);
        assert!(replacement_backups(&dest).is_empty());
        assert!(!PathBuf::from(format!("{}.partial", dest.display())).exists());
    }

    #[test]
    fn a_foreign_folder_at_an_engine_destination_is_left_in_place_and_refused() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let dest = poly_dest(&lib);
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join("keep.txt"), b"user folder keep").unwrap();
        let zip = a_poly_engine_zip();
        let err = install_poly_engine(&lib, &zip, |_| Ok((poly_engine_meta(), "0.1.66-cuda13".into()))).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains(&dest.to_string_lossy().to_string()), "{msg}");
        assert!(msg.to_lowercase().contains("not") && msg.to_lowercase().contains("left"), "{msg}");
        assert_eq!(std::fs::read(dest.join("keep.txt")).unwrap(), b"user folder keep");
        assert!(!dest.join("strata-poly.exe").exists());
        assert!(replacement_backups(&dest).is_empty());
        assert!(!lib.engines_dir(EngineId::Polystrata).join(".installing").exists());
    }

    #[test]
    fn a_foreign_folder_at_a_component_destination_is_left_in_place_and_refused() {
        use std::sync::Arc;
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let dest = component_dir(&lib, Component::PolyControl);
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join("keep.txt"), b"user component keep").unwrap();
        let zip = a_poly_control_zip();
        let fixture = Arc::new(CachedFixtureDownloader::new(zip));
        let dl: Arc<dyn Downloader> = fixture;
        let err = with_ctx(&lib, &Some(dl), &crate::adapter::NoProgress, |ctx| install_component(ctx, Component::PolyControl)).unwrap_err();
        assert!(err.to_string().contains(&dest.to_string_lossy().to_string()), "{err}");
        assert_eq!(std::fs::read(dest.join("keep.txt")).unwrap(), b"user component keep");
        assert!(!poly_control_root(&dest).exists());
        assert!(replacement_backups(&dest).is_empty());
        assert!(!PathBuf::from(format!("{}.partial", dest.display())).exists());
    }

    #[test]
    fn a_link_at_an_engine_destination_is_not_followed_and_is_refused() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let dest = poly_dest(&lib);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        let real = t.path().join("real-engine-folder");
        write_valid_old_engine_build(&real, "0.1.66", b"real target engine exe");
        if !make_dir_link(&dest, &real) {
            eprintln!("skipping: this system could not make a directory link");
            return;
        }
        assert!(engine_build::installed_builds(&lib, EngineId::Polystrata).is_empty(), "a linked target is never listed as an installed build");
        let zip = a_poly_engine_zip();
        let err = install_poly_engine(&lib, &zip, |_| Ok((poly_engine_meta(), "0.1.66-cuda13".into()))).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains(&dest.to_string_lossy().to_string()), "{msg}");
        assert!(msg.to_lowercase().contains("link"), "{msg}");
        let meta = std::fs::symlink_metadata(&dest).unwrap();
        assert!(crate::reparse::metadata_is_link(&dest, &meta), "the link is still at dest");
        assert_eq!(std::fs::read(real.join("strata-poly.exe")).unwrap(), b"real target engine exe");
        assert!(replacement_backups(&dest).is_empty());
    }

    #[test]
    fn a_link_at_a_component_destination_is_not_followed_and_is_refused() {
        use std::sync::Arc;
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let dest = component_dir(&lib, Component::PolyControl);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        let real = t.path().join("real-component-folder");
        write_valid_old_component(&real, Component::PolyControl);
        std::fs::write(real.join("real-marker.txt"), b"real component marker").unwrap();
        if !make_dir_link(&dest, &real) {
            eprintln!("skipping: this system could not make a directory link");
            return;
        }
        let zip = a_poly_control_zip();
        let fixture = Arc::new(CachedFixtureDownloader::new(zip));
        let dl: Arc<dyn Downloader> = fixture;
        assert_eq!(installed_component(&lib, Component::PolyControl), None, "a linked component target is never listed as installed");
        let err = with_ctx(&lib, &Some(dl), &crate::adapter::NoProgress, |ctx| install_component(ctx, Component::PolyControl)).unwrap_err();
        assert!(err.to_string().to_lowercase().contains("link"), "{err}");
        let meta = std::fs::symlink_metadata(&dest).unwrap();
        assert!(crate::reparse::metadata_is_link(&dest, &meta));
        assert_eq!(std::fs::read(real.join("real-marker.txt")).unwrap(), b"real component marker");
        assert!(!poly_control_root(&real).exists(), "nothing was installed through the link");
        assert!(replacement_backups(&dest).is_empty());
    }

    #[test]
    fn a_target_that_changes_after_the_early_check_is_not_replaced() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let dest = poly_dest(&lib);
        let body = b"appeared after the early check 2d9b";
        let zip = a_poly_engine_zip();
        let target = dest.clone();
        let dl = EffectDownloader {
            bytes: zip.clone(),
            effect: Box::new(move || {
                std::fs::create_dir_all(target.parent().unwrap()).unwrap();
                std::fs::write(&target, body).unwrap();
            }),
        };
        let sink = crate::adapter::NoProgress;
        let ctx = Ctx { lib: &lib, dl: &dl, sink: &sink, budget: None, mirrors: EngineMirrors::none() };
        let asset = poly_engine_asset();
        let upstream = crate::build_manifest::Upstream::pinned("test/polystrata", "v0.1.66", std::slice::from_ref(&asset));
        let unpack = |archive: &Path, staging: &Path| {
            extract::extract_zip(archive, staging, &|n| Some(PathBuf::from(n)), "unpack polystrata engine", &sink, None).map(|_| ())
        };
        let finish = |_: &Path| Ok((poly_engine_meta(), "0.1.66-cuda13".into()));
        let err = install_engine_files(&ctx, EngineId::Polystrata, &asset, upstream, &unpack, &finish).unwrap_err();
        assert!(err.to_string().contains(&dest.to_string_lossy().to_string()), "{err}");
        assert!(dest.is_file() && std::fs::read(&dest).unwrap() == body, "the changed target stays exactly as it was");
        assert!(replacement_backups(&dest).is_empty());
        assert!(!lib.engines_dir(EngineId::Polystrata).join(".installing").exists());
    }

    struct CompeteAfterSeenTarget {
        dest: PathBuf,
        seen: std::sync::atomic::AtomicBool,
        created: std::sync::atomic::AtomicBool,
    }
    impl Progress for CompeteAfterSeenTarget {
        fn event(&self, _: crate::adapter::ProgressEvent) {}
        fn cancelled(&self) -> bool {
            if self.dest.exists() {
                self.seen.store(true, std::sync::atomic::Ordering::SeqCst);
                return false;
            }
            if !self.seen.load(std::sync::atomic::Ordering::SeqCst) {
                return false;
            }
            if !self.created.swap(true, std::sync::atomic::Ordering::SeqCst) {
                std::fs::create_dir_all(&self.dest).unwrap();
                std::fs::write(self.dest.join("concurrent.txt"), b"concurrent keep").unwrap();
            }
            true
        }
    }

    #[test]
    fn a_recovery_copy_of_a_valid_old_build_is_hidden_from_discovery_and_never_returned() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let dest = poly_dest(&lib);
        let zip = a_poly_engine_zip();
        let sink = CompeteAfterSeenTarget {
            dest: dest.clone(),
            seen: std::sync::atomic::AtomicBool::new(false),
            created: std::sync::atomic::AtomicBool::new(false),
        };
        let old_exe = b"old engine exe kept for recovery";
        let err = install_poly_engine_with_sink(&lib, &zip, &sink, |_| {
            write_valid_old_engine_build(&dest, "0.1.66", old_exe);
            Ok((poly_engine_meta(), "0.1.66-cuda13".into()))
        })
        .unwrap_err();
        let backups = replacement_backups(&dest);
        assert_eq!(backups.len(), 1, "the old build stays in one named recovery copy: {err:?}");
        let backup = &backups[0];
        assert!(backup.file_name().unwrap().to_string_lossy().starts_with('.'), "the recovery copy is dot-prefixed and outside discovery: {}", backup.display());
        assert_eq!(std::fs::read(backup.join("strata-poly.exe")).unwrap(), old_exe);
        assert!(backup.join("engine.json").is_file());
        match &err {
            Error::InstallNeedsRecovery { backup: named, destination, .. } => {
                assert_eq!(named, backup);
                assert_eq!(destination, &dest);
            }
            other => panic!("expected a recovery error naming the copy, got {other:?}"),
        }
        assert!(err.to_string().contains(&backup.to_string_lossy().to_string()), "{err}");
        assert_eq!(std::fs::read(dest.join("concurrent.txt")).unwrap(), b"concurrent keep");
        assert!(engine_build::installed_builds(&lib, EngineId::Polystrata).is_empty(), "the recovery copy is not an installed build");
        let retry = install_poly_engine(&lib, &zip, |_| Ok((poly_engine_meta(), "0.1.66-cuda13".into())));
        assert!(retry.is_err(), "the next install must not return the recovery copy as existing: {:?}", retry.map(|b| b.root));
        assert_eq!(std::fs::read(dest.join("concurrent.txt")).unwrap(), b"concurrent keep", "the competitor is never replaced or cleaned");
        assert_eq!(std::fs::read(backup.join("strata-poly.exe")).unwrap(), old_exe, "the recovery copy stays intact");
        assert!(!dest.join("strata-poly.exe").exists());
        // a legitimate version is still discovered, and the hidden recovery copy still is not
        let legit = lib.engines_dir(EngineId::Polystrata).join("0.1.65-cuda13");
        write_valid_old_engine_build(&legit, "0.1.65", b"legitimate newer library version");
        let listed = engine_build::installed_builds(&lib, EngineId::Polystrata);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].root, legit, "only the legitimate build is listed");
        assert!(backup.is_dir(), "the recovery copy remains locatable at the path the error named");
    }

    #[test]
    fn a_legacy_unprefixed_replaced_copy_is_also_not_an_installed_build() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let legit = poly_dest(&lib);
        write_valid_old_engine_build(&legit, "0.1.66", b"legitimate engine");
        let legacy = lib.engines_dir(EngineId::Polystrata).join("0.1.66-cuda13.replaced-1-0");
        write_valid_old_engine_build(&legacy, "0.1.66", b"legacy parked engine");
        let listed = engine_build::installed_builds(&lib, EngineId::Polystrata);
        assert_eq!(listed.len(), 1, "a parked copy from an older build is not an installed build: {:?}", listed.iter().map(|b| &b.root).collect::<Vec<_>>());
        assert_eq!(listed[0].root, legit);
        // A legitimate version whose name merely contains `.replaced-` (not the parked `<pid>-<counter>` form) is listed.
        let odd_version = lib.engines_dir(EngineId::Polystrata).join("0.1.64.replaced-feature-cuda13");
        write_valid_old_engine_build(&odd_version, "0.1.64.replaced-feature", b"legitimate odd version");
        let listed = engine_build::installed_builds(&lib, EngineId::Polystrata);
        let roots: Vec<PathBuf> = listed.iter().map(|b| b.root.clone()).collect();
        assert!(roots.contains(&legit) && roots.contains(&odd_version), "{roots:?}");
        assert!(!roots.contains(&legacy));
    }

    // ---- component space checks with a verified cached archive ----

    fn synthetic_asset(name: &'static str, bytes: &[u8]) -> Asset {
        let sha = digest_bytes(bytes);
        Asset {
            name,
            url: "https://example.invalid/component-asset",
            size: bytes.len() as u64,
            sha256: Box::leak(sha.into_boxed_str()),
        }
    }

    #[test]
    fn a_verified_component_archive_only_requires_the_incremental_space_it_adds() {
        let t = tempfile::tempdir().unwrap();
        let downloads = t.path().join("downloads");
        std::fs::create_dir_all(&downloads).unwrap();
        let good = vec![7u8; 4096];
        let good_asset = synthetic_asset("cached.zip", &good);
        std::fs::write(downloads.join(good_asset.name), &good).unwrap();

        let missing = vec![9u8; 2048];
        let missing_asset = synthetic_asset("missing.zip", &missing);

        let corrupt_pin = vec![1u8; 4096];
        let corrupt_asset = synthetic_asset("corrupt.zip", &corrupt_pin);
        std::fs::write(downloads.join(corrupt_asset.name), vec![5u8; 4096]).unwrap(); // same size, wrong SHA-256

        let stale_pin = vec![3u8; 2048];
        let stale_asset = synthetic_asset("stale.zip", &stale_pin);
        std::fs::write(downloads.join(stale_asset.name), vec![4u8; 1024]).unwrap(); // old bytes and old size

        let assets = vec![good_asset, missing_asset, corrupt_asset, stale_asset];
        let total: u64 = assets.iter().map(|a| a.size).sum();
        let (disk, budget) = component_space_needs(&assets, &downloads);
        assert_eq!(
            disk,
            total.saturating_mul(2).saturating_add(512 << 20) - good_asset.size,
            "only the verified archive's download bytes are already on disk"
        );
        let expected_budget = (total - good_asset.size).saturating_mul(3) + good_asset.size;
        assert_eq!(budget, expected_budget, "the budget plans only the new download bytes plus unpacking; the cached archive contributes only what it unpacks");

        // The smaller check is the real one: a drive that can hold the incremental need passes here even though the
        // old download-inclusive estimate would refuse it, and one byte less still fails.
        let lib = Library::new(t.path().join("lib"));
        let old_estimate = total.saturating_mul(2).saturating_add(512 << 20);
        assert!(disk < old_estimate, "the verified cache lowered the estimate ({disk} < {old_estimate})");
        need_space_with(&lib, disk, "component", &|_| Ok(disk)).unwrap();
        let e = need_space_with(&lib, disk, "component", &|_| Ok(disk - 1)).unwrap_err();
        assert!(matches!(e, Error::Unsupported(_)), "{e}");
        let trial = plinth_runtime::budget::Budget::new(t.path().join("ledger"), budget);
        trial.check("component install", budget).unwrap();
        assert!(trial.check("one byte over", budget + 1).is_err());
    }

    #[test]
    fn a_corrupted_or_stale_component_cache_still_needs_its_full_budget() {
        let t = tempfile::tempdir().unwrap();
        let downloads = t.path().join("downloads");
        std::fs::create_dir_all(&downloads).unwrap();
        let pinned = vec![6u8; 5000];
        let asset = synthetic_asset("tampered.zip", &pinned);
        let total = asset.size;
        let full_disk = total.saturating_mul(2).saturating_add(512 << 20);
        let full_budget = total.saturating_mul(3);

        // corrupted bytes with the right length are not reused
        std::fs::write(downloads.join(asset.name), vec![8u8; 5000]).unwrap();
        assert_eq!(component_space_needs(std::slice::from_ref(&asset), &downloads), (full_disk, full_budget));
        assert_eq!(component_space_needs_with(std::slice::from_ref(&asset), &downloads, &component_archive_verified), (full_disk, full_budget));

        // stale bytes from another pin, with another length, are not reused either
        std::fs::write(downloads.join(asset.name), vec![2u8; 1234]).unwrap();
        assert_eq!(component_space_needs(std::slice::from_ref(&asset), &downloads), (full_disk, full_budget));

        // only the exact published bytes count as the cached archive
        std::fs::write(downloads.join(asset.name), &pinned).unwrap();
        assert_eq!(
            component_space_needs(std::slice::from_ref(&asset), &downloads),
            (full_disk - total, total),
            "a verified archive needs its unpacked bytes, not another download or the full unpacking estimate"
        );
    }

    #[test]
    fn a_verified_component_zip_counts_its_real_unpacked_bytes_not_its_archive_size() {
        let t = tempfile::tempdir().unwrap();
        let downloads = t.path().join("downloads");
        std::fs::create_dir_all(&downloads).unwrap();
        let zip_path = downloads.join("actual.zip");
        let body = 64 * 1024usize;
        a_zip_with(&zip_path, "payload.bin", body);
        let packed = std::fs::read(&zip_path).unwrap();
        let asset = synthetic_asset("actual.zip", &packed);
        assert!(asset.size < body as u64, "the fixture zip is compressed ({})", asset.size);
        let (disk, budget) = component_space_needs(std::slice::from_ref(&asset), &downloads);
        assert_eq!(disk, body as u64 + (512 << 20), "the cached archive needs only its unpacked bytes plus the free-space margin");
        assert_eq!(budget, body as u64, "the budget plans exactly the unpacked bytes, no download");
        // One byte short of the real unpacked size is still refused.
        let lib = Library::new(t.path().join("lib"));
        let e = need_space_with(&lib, disk, "component", &|_| Ok(disk - 1)).unwrap_err();
        assert!(matches!(e, Error::Unsupported(_)), "{e}");
        // And a corrupted archive with the same filename and length falls back to the full download+unpack budget.
        std::fs::write(&zip_path, vec![1u8; packed.len()]).unwrap();
        let (full_disk, full_budget) = component_space_needs(std::slice::from_ref(&asset), &downloads);
        assert_eq!(full_disk, asset.size.saturating_mul(2).saturating_add(512 << 20));
        assert_eq!(full_budget, asset.size.saturating_mul(3));
    }

    #[test]
    fn a_verified_component_zip_counts_only_the_entries_its_installer_writes() {
        use std::io::Write;
        let t = tempfile::tempdir().unwrap();
        let zip_path = t.path().join("cuda.zip");
        let mut w = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());
        let o = zip::write::SimpleFileOptions::default();
        w.start_file("cuda/bin/cudart64_13.dll", o).unwrap();
        w.write_all(&vec![1u8; 1234]).unwrap();
        w.start_file("cuda/docs/readme.txt", o).unwrap();
        w.write_all(&vec![2u8; 40_000]).unwrap();
        w.finish().unwrap();
        let asset = Asset {
            name: "cuda.zip",
            url: "https://example.invalid/cuda.zip",
            size: std::fs::metadata(&zip_path).unwrap().len(),
            sha256: "0000000000000000000000000000000000000000000000000000000000000000",
        };
        assert_eq!(cached_component_archive_unpacked(Component::PolyCuda, &asset, &zip_path), 1234);
        assert_eq!(cached_archive_unpacked(&zip_path, asset.size), 41_234);
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_component_cache_is_not_trusted_as_a_verified_archive() {
        let t = tempfile::tempdir().unwrap();
        let downloads = t.path().join("downloads");
        std::fs::create_dir_all(&downloads).unwrap();
        let pinned = vec![3u8; 3000];
        let asset = synthetic_asset("linked.zip", &pinned);
        let real = t.path().join("real-cache.zip");
        std::fs::write(&real, &pinned).unwrap();
        std::os::unix::fs::symlink(&real, downloads.join(asset.name)).unwrap();
        let total = asset.size;
        assert_eq!(
            component_space_needs(std::slice::from_ref(&asset), &downloads),
            (total.saturating_mul(2).saturating_add(512 << 20), total.saturating_mul(3)),
            "a link at the cache path is not the published archive"
        );
    }

    // ---- boundary changes and cleanup identity ----

    #[test]
    fn a_target_swapped_between_the_check_and_the_move_is_restored_and_refused() {
        let t = tempfile::tempdir().unwrap();
        let dest = t.path().join("dest");
        mark_owned_incomplete_engine_target(&dest);
        std::fs::write(dest.join("keep.txt"), b"old owned folder").unwrap();
        let from = t.path().join("new-stage");
        std::fs::create_dir_all(&from).unwrap();
        std::fs::write(from.join("new.txt"), b"new").unwrap();
        let swapped_body = b"swapped regular file 9b3e";
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let err = replace_into_place_when(
            "move the test folder into place",
            &from,
            &dest,
            InstallTarget::Engine(EngineId::Polystrata),
            &|| {
                // Call 0 is the initial cancellation check; call 1 is the check inside the no-replace move right
                // after the target was validated. Swap the owned folder for a regular file between the two.
                if calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1 {
                    std::fs::remove_dir_all(&dest).unwrap();
                    std::fs::write(&dest, swapped_body).unwrap();
                }
                false
            },
        )
        .unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains(&dest.to_string_lossy().to_string()), "{msg}");
        assert!(msg.to_lowercase().contains("file"), "{msg}");
        assert!(dest.is_file(), "the swapped file is back exactly at the destination");
        assert_eq!(std::fs::read(&dest).unwrap(), swapped_body);
        assert!(from.join("new.txt").is_file(), "the new folder was not published");
        assert!(replacement_backups(&dest).is_empty(), "no recovery copy is left when the restore succeeds");
    }

    #[test]
    fn cleanup_only_removes_the_parked_directory_with_the_parked_identity() {
        let t = tempfile::tempdir().unwrap();
        let parked_path = t.path().join("parked");
        std::fs::create_dir_all(&parked_path).unwrap();
        std::fs::write(parked_path.join("old.txt"), b"old parked").unwrap();
        let identity = directory_identity(&parked_path).unwrap();
        let parked = ParkedTarget { path: parked_path.clone(), identity };
        // Another folder takes the same path before cleanup: it must not be deleted.
        let moved_away = t.path().join("moved-away");
        std::fs::rename(&parked_path, &moved_away).unwrap();
        std::fs::create_dir_all(&parked_path).unwrap();
        std::fs::write(parked_path.join("competitor.txt"), b"competitor keep").unwrap();
        remove_parked_copy(&parked);
        assert_eq!(std::fs::read(parked_path.join("competitor.txt")).unwrap(), b"competitor keep");
        assert_eq!(std::fs::read(moved_away.join("old.txt")).unwrap(), b"old parked");
        // A link in its place is not followed or deleted either.
        std::fs::remove_dir_all(&parked_path).unwrap();
        let real = t.path().join("real-target");
        std::fs::create_dir_all(&real).unwrap();
        std::fs::write(real.join("keep.txt"), b"real keep").unwrap();
        if make_dir_link(&parked_path, &real) {
            remove_parked_copy(&parked);
            let meta = std::fs::symlink_metadata(&parked_path).unwrap();
            assert!(crate::reparse::metadata_is_link(&parked_path, &meta), "the link is still there");
            assert_eq!(std::fs::read(real.join("keep.txt")).unwrap(), b"real keep");
        }
    }

    #[test]
    fn a_successful_replacement_leaves_other_backup_names_and_siblings_alone() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let dest = poly_dest(&lib);
        mark_owned_incomplete_engine_target(&dest);
        std::fs::write(dest.join("keep.txt"), b"old engine keep").unwrap();
        let parent = dest.parent().unwrap().to_path_buf();
        let sentinel = parent.join(".0.1.66-cuda13.replaced-999999-0");
        std::fs::create_dir_all(&sentinel).unwrap();
        std::fs::write(sentinel.join("sentinel.txt"), b"sentinel keep").unwrap();
        std::fs::write(parent.join("sibling.txt"), b"sibling keep").unwrap();
        let zip = a_poly_engine_zip();
        let done = install_poly_engine(&lib, &zip, |_| Ok((poly_engine_meta(), "0.1.66-cuda13".into()))).unwrap();
        assert_eq!(done.root, dest);
        assert!(dest.join("strata-poly.exe").is_file());
        assert_eq!(std::fs::read(sentinel.join("sentinel.txt")).unwrap(), b"sentinel keep");
        assert_eq!(std::fs::read(parent.join("sibling.txt")).unwrap(), b"sibling keep");
        let backups = replacement_backups(&dest);
        assert_eq!(backups, vec![sentinel], "only the preexisting sentinel remains; this replacement's parked copy was cleaned");
    }

    #[test]
    fn a_manually_populated_cuda_component_folder_without_a_receipt_is_left_in_place() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let dest = component_dir(&lib, Component::PolyCuda);
        std::fs::create_dir_all(&dest).unwrap();
        for dll in ["cudart64_13.dll", "cublas64_13.dll", "cublasLt64_13.dll"] {
            std::fs::write(dest.join(dll), format!("manual {dll} bytes")).unwrap();
        }
        let sentinel = b"unrelated person's file in a manual CUDA folder 7c2e";
        std::fs::write(dest.join("my-notes.txt"), sentinel).unwrap();
        let dl = FakeArchive(Vec::new());
        let sink = crate::adapter::NoProgress;
        let ctx = Ctx { lib: &lib, dl: &dl, sink: &sink, budget: None, mirrors: EngineMirrors::none() };
        let err = build_component(&ctx, Component::PolyCuda, &|partial| {
            std::fs::write(partial.join("new-marker.txt"), b"new").unwrap();
            Ok(())
        })
        .unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains(&dest.to_string_lossy().to_string()), "{msg}");
        assert!(msg.to_lowercase().contains("not") && msg.to_lowercase().contains("left"), "{msg}");
        assert_eq!(std::fs::read(dest.join("my-notes.txt")).unwrap(), sentinel, "the unrelated sentinel survives byte for byte");
        for dll in ["cudart64_13.dll", "cublas64_13.dll", "cublasLt64_13.dll"] {
            assert_eq!(std::fs::read_to_string(dest.join(dll)).unwrap(), format!("manual {dll} bytes"));
        }
        assert!(!dest.join("new-marker.txt").exists());
        assert!(!dest.join(RECEIPT).exists());
        assert!(replacement_backups(&dest).is_empty());
        assert!(!PathBuf::from(format!("{}.partial", dest.display())).exists());
    }

    // ---- Cloud Files reparse points in discovery, ensure-install, replacement and rollback ----

    const TAG_CLOUD: u32 = 0x9000_001A;
    const TAG_ONEDRIVE: u32 = 0x8000_0021;
    const TAG_UNKNOWN: u32 = 0x8000_0017;

    #[test]
    fn cloud_marked_component_with_receipt_is_ready_keeps_extra_files_and_is_not_moved() {
        use crate::reparse::testing;
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("own"));
        let dest = component_dir(&lib, Component::PolyControl);
        let terminal = a_poly_control_folder(&dest);
        component_receipt(&dest, Component::PolyControl.id(), &[assets::POLY_CONTROL]);
        std::fs::write(dest.join("extra-user-file.txt"), b"keep me 41a7").unwrap();
        let receipt_before = std::fs::read(dest.join(RECEIPT)).unwrap();
        let fixture = std::sync::Arc::new(CachedFixtureDownloader::new(a_poly_control_zip()));
        let dl: std::sync::Arc<dyn Downloader> = fixture.clone();
        testing::with_tag(&dest, TAG_CLOUD, || {
            assert_eq!(installed_component(&lib, Component::PolyControl), Some(dest.clone()));
            assert_eq!(poly_control_dir(&lib), Some(terminal.clone()));
            let plan = plan_install(&lib, EngineId::Polystrata).unwrap();
            assert!(plan.items.iter().find(|i| i.name == "polystrata-control").unwrap().present);
            let got = with_ctx(&lib, &Some(dl.clone()), &crate::adapter::NoProgress, |ctx| install_component(ctx, Component::PolyControl)).unwrap();
            assert_eq!(got, dest);
        });
        assert_eq!(fixture.writes(), 0, "an already installed cloud component is not downloaded again");
        assert_eq!(std::fs::read(dest.join("extra-user-file.txt")).unwrap(), b"keep me 41a7");
        assert_eq!(std::fs::read(dest.join(RECEIPT)).unwrap(), receipt_before);
        assert!(replacement_backups(&dest).is_empty());
        assert!(!PathBuf::from(format!("{}.partial", dest.display())).exists());

        // The legacy folder name is read as it is and never renamed or moved either.
        let t2 = tempfile::tempdir().unwrap();
        let lib2 = Library::new(t2.path().join("legacy"));
        let legacy = components_dir(&lib2).join("polystrata-control-df2c3ff3");
        let legacy_terminal = a_poly_control_folder(&legacy);
        component_receipt(&legacy, "polystrata-control-df2c3ff3", &[assets::POLY_CONTROL]);
        std::fs::write(legacy.join("legacy-extra.txt"), b"legacy keep 8d20").unwrap();
        let fixture2 = std::sync::Arc::new(CachedFixtureDownloader::new(a_poly_control_zip()));
        let dl2: std::sync::Arc<dyn Downloader> = fixture2.clone();
        testing::with_tag(&legacy, TAG_ONEDRIVE, || {
            assert_eq!(installed_component(&lib2, Component::PolyControl), Some(legacy.clone()));
            assert_eq!(poly_control_dir(&lib2), Some(legacy_terminal.clone()));
            let got = with_ctx(&lib2, &Some(dl2.clone()), &crate::adapter::NoProgress, |ctx| install_component(ctx, Component::PolyControl)).unwrap();
            assert_eq!(got, legacy);
        });
        assert_eq!(fixture2.writes(), 0);
        assert!(!component_dir(&lib2, Component::PolyControl).exists(), "nothing is copied to the new component name");
        assert_eq!(std::fs::read(legacy.join("legacy-extra.txt")).unwrap(), b"legacy keep 8d20");
        assert!(legacy.join(RECEIPT).is_file());
        assert!(replacement_backups(&legacy).is_empty());
    }

    #[test]
    fn cloud_marked_unconfirmed_engine_and_component_folders_are_left_in_place() {
        use crate::reparse::testing;
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("engine"));
        let dest = poly_dest(&lib);
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join("my-engine-notes.txt"), b"person engine notes 77b1").unwrap();
        let err = testing::with_tag(&dest, TAG_CLOUD, || {
            install_poly_engine(&lib, &a_poly_engine_zip(), |_| Ok((poly_engine_meta(), "0.1.66-cuda13".into())))
        })
        .unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains(&dest.to_string_lossy().to_string()), "{msg}");
        assert!(msg.to_lowercase().contains("not") && msg.to_lowercase().contains("left"), "{msg}");
        assert_eq!(std::fs::read(dest.join("my-engine-notes.txt")).unwrap(), b"person engine notes 77b1");
        assert!(!dest.join("strata-poly.exe").exists());
        assert!(replacement_backups(&dest).is_empty());
        assert!(!lib.engines_dir(EngineId::Polystrata).join(".installing").exists());

        let t2 = tempfile::tempdir().unwrap();
        let lib2 = Library::new(t2.path().join("component"));
        let dest2 = component_dir(&lib2, Component::PolyCuda);
        std::fs::create_dir_all(&dest2).unwrap();
        for dll in ["cudart64_13.dll", "cublas64_13.dll", "cublasLt64_13.dll"] {
            std::fs::write(dest2.join(dll), format!("manual {dll} bytes")).unwrap();
        }
        let sentinel = b"unrelated cloud folder content 2a4f";
        std::fs::write(dest2.join("my-notes.txt"), sentinel).unwrap();
        let dl = FakeArchive(Vec::new());
        let sink = crate::adapter::NoProgress;
        let ctx = Ctx { lib: &lib2, dl: &dl, sink: &sink, budget: None, mirrors: EngineMirrors::none() };
        let err = testing::with_tag(&dest2, TAG_CLOUD, || {
            build_component(&ctx, Component::PolyCuda, &|partial| {
                std::fs::write(partial.join("new-marker.txt"), b"new").unwrap();
                Ok(())
            })
        })
        .unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains(&dest2.to_string_lossy().to_string()), "{msg}");
        assert!(msg.to_lowercase().contains("not") && msg.to_lowercase().contains("left"), "{msg}");
        assert_eq!(std::fs::read(dest2.join("my-notes.txt")).unwrap(), sentinel);
        for dll in ["cudart64_13.dll", "cublas64_13.dll", "cublasLt64_13.dll"] {
            assert_eq!(std::fs::read_to_string(dest2.join(dll)).unwrap(), format!("manual {dll} bytes"));
        }
        assert!(!dest2.join("new-marker.txt").exists());
        assert!(!dest2.join(RECEIPT).exists());
        assert!(replacement_backups(&dest2).is_empty());
        assert!(!PathBuf::from(format!("{}.partial", dest2.display())).exists());
    }

    #[test]
    fn cloud_marked_confirmed_component_target_requires_the_matching_receipt() {
        use crate::reparse::testing;
        let t = tempfile::tempdir().unwrap();
        let dest = t.path().join("dest");
        write_valid_old_component(&dest, Component::PolyControl);
        std::fs::write(dest.join("old-extra.txt"), b"owned old extra").unwrap();
        let from = t.path().join("new-stage");
        std::fs::create_dir_all(&from).unwrap();
        std::fs::write(from.join("new.txt"), b"new").unwrap();
        testing::with_tag(&dest, TAG_CLOUD, || {
            let err = replace_into_place_when(
                "move the test folder into place",
                &from,
                &dest,
                InstallTarget::Component(Component::PolyCuda),
                &|| false,
            )
            .unwrap_err();
            assert!(err.to_string().to_lowercase().contains("not a confirmed"), "a receipt for another component proves nothing: {err}");
            assert!(dest.join("old-extra.txt").is_file() && from.join("new.txt").is_file());
            replace_into_place_when(
                "move the test folder into place",
                &from,
                &dest,
                InstallTarget::Component(Component::PolyControl),
                &|| false,
            )
            .unwrap();
        });
        assert!(dest.join("new.txt").is_file());
        assert!(!dest.join("old-extra.txt").exists(), "a confirmed Plinth-owned folder is replaced as a whole only after the new folder is accepted");
        assert!(replacement_backups(&dest).is_empty());
    }

    #[test]
    fn cloud_marked_engine_build_is_discovered_and_ensure_install_returns_it_untouched() {
        use crate::reparse::testing;
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let dest = poly_dest(&lib);
        write_valid_old_engine_build(&dest, "0.1.66", b"cloud engine exe 5c11");
        std::fs::write(dest.join("person-extra.txt"), b"person extra 9f0c").unwrap();
        testing::with_tag(&dest, TAG_CLOUD, || {
            let listed = engine_build::installed_builds(&lib, EngineId::Polystrata);
            assert_eq!(listed.len(), 1);
            assert_eq!(listed[0].root, dest);
            let plan = plan_install(&lib, EngineId::Polystrata).unwrap();
            assert!(plan.items.iter().any(|i| i.name == "engine" && i.present), "the cloud build is shown as already installed");
            let done = install_poly_engine(&lib, &a_poly_engine_zip(), |_| panic!("an existing cloud build must not be unpacked again")).unwrap();
            assert_eq!(done.root, dest);
        });
        assert_eq!(std::fs::read(dest.join("strata-poly.exe")).unwrap(), b"cloud engine exe 5c11");
        assert_eq!(std::fs::read(dest.join("person-extra.txt")).unwrap(), b"person extra 9f0c");
        assert!(replacement_backups(&dest).is_empty());
        assert!(!lib.engines_dir(EngineId::Polystrata).join(".installing").exists());
        assert!(!lib.downloads_dir().join("test-poly-engine.zip").exists());
    }

    #[test]
    fn cloud_marked_confirmed_engine_target_is_replaced_after_success() {
        use crate::reparse::testing;
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let dest = poly_dest(&lib);
        mark_owned_incomplete_engine_target(&dest);
        std::fs::write(dest.join("old-extra.txt"), b"old owned extra").unwrap();
        testing::with_tag(&dest, TAG_CLOUD, || {
            let done = install_poly_engine(&lib, &a_poly_engine_zip(), |_| Ok((poly_engine_meta(), "0.1.66-cuda13".into()))).unwrap();
            assert_eq!(done.root, dest);
        });
        assert!(dest.join("strata-poly.exe").is_file());
        assert!(!dest.join("old-extra.txt").exists());
        assert!(replacement_backups(&dest).is_empty());
        assert!(!lib.engines_dir(EngineId::Polystrata).join(".installing").exists());
        assert!(!lib.downloads_dir().join("test-poly-engine.zip").exists());
    }

    #[test]
    fn unknown_or_unreadable_reparse_tags_stay_conservatively_protected() {
        use crate::reparse::testing;
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("engine"));
        let dest = poly_dest(&lib);
        write_valid_old_engine_build(&dest, "0.1.66", b"old engine exe 6e02");
        std::fs::write(dest.join("keep.txt"), b"keep 6e02").unwrap();
        let err = testing::with_tag(&dest, TAG_UNKNOWN, || {
            install_poly_engine(&lib, &a_poly_engine_zip(), |_| Ok((poly_engine_meta(), "0.1.66-cuda13".into())))
        })
        .unwrap_err();
        assert!(err.to_string().to_lowercase().contains("link"), "an unknown tag is protected like a link: {err}");
        testing::with_tag(&dest, TAG_UNKNOWN, || {
            assert!(engine_build::installed_builds(&lib, EngineId::Polystrata).is_empty());
            assert!(matches!(inspect_replaceable_target(&dest, InstallTarget::Engine(EngineId::Polystrata)), Err(TargetRefusal::Link)));
        });
        testing::with_unreadable(&dest, || {
            assert!(engine_build::installed_builds(&lib, EngineId::Polystrata).is_empty());
            assert!(matches!(inspect_replaceable_target(&dest, InstallTarget::Engine(EngineId::Polystrata)), Err(TargetRefusal::Link)));
        });
        assert_eq!(std::fs::read(dest.join("strata-poly.exe")).unwrap(), b"old engine exe 6e02");
        assert_eq!(std::fs::read(dest.join("keep.txt")).unwrap(), b"keep 6e02");
        assert!(replacement_backups(&dest).is_empty());
        assert!(!lib.engines_dir(EngineId::Polystrata).join(".installing").exists());

        let dest2 = component_dir(&lib, Component::PolyControl);
        write_valid_old_component(&dest2, Component::PolyControl);
        std::fs::write(dest2.join("keep.txt"), b"component keep 6e02").unwrap();
        let dl: std::sync::Arc<dyn Downloader> = std::sync::Arc::new(FakeArchive(Vec::new()));
        let err = testing::with_tag(&dest2, TAG_UNKNOWN, || {
            with_ctx(&lib, &Some(dl.clone()), &crate::adapter::NoProgress, |ctx| install_component(ctx, Component::PolyControl))
        })
        .unwrap_err();
        assert!(err.to_string().to_lowercase().contains("link"), "{err}");
        testing::with_tag(&dest2, TAG_UNKNOWN, || assert_eq!(installed_component(&lib, Component::PolyControl), None));
        assert_eq!(std::fs::read(dest2.join("keep.txt")).unwrap(), b"component keep 6e02");
        assert!(dest2.join(RECEIPT).is_file());
        assert!(replacement_backups(&dest2).is_empty());

        // Cleanup refuses an unknown-tag parked folder even when its identity was captured before.
        let parked_path = t.path().join("parked-unknown");
        std::fs::create_dir_all(&parked_path).unwrap();
        std::fs::write(parked_path.join("old.txt"), b"old parked").unwrap();
        let identity = directory_identity(&parked_path).unwrap();
        let parked = ParkedTarget { path: parked_path.clone(), identity };
        testing::with_tag(&parked_path, TAG_UNKNOWN, || remove_parked_copy(&parked));
        assert_eq!(std::fs::read(parked_path.join("old.txt")).unwrap(), b"old parked");
    }

    #[test]
    fn cloud_marked_target_survives_cancel_and_failed_move_and_is_restored() {
        use crate::reparse::testing::{with_rule, SyntheticReparse};
        let t = tempfile::tempdir().unwrap();
        let dest = t.path().join("dest");
        write_valid_old_engine_build(&dest, "0.1.66", b"old cloud engine 3b1f");
        std::fs::write(dest.join("keep.txt"), b"old cloud keep 3b1f").unwrap();
        let from = t.path().join("new-stage");
        std::fs::create_dir_all(&from).unwrap();
        std::fs::write(from.join("new.txt"), b"new").unwrap();
        let dest_name = dest.file_name().unwrap().to_string_lossy().to_string();
        let backup_prefix = format!(".{dest_name}.replaced-");
        let target = dest.clone();
        let rule = move |p: &Path| {
            if p == target || p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(&backup_prefix)) {
                Some(SyntheticReparse::Tag(TAG_CLOUD))
            } else {
                None
            }
        };
        with_rule(rule, || {
            let calls = std::sync::atomic::AtomicUsize::new(0);
            let err = replace_into_place_when(
                "move the test folder into place",
                &from,
                &dest,
                InstallTarget::Engine(EngineId::Polystrata),
                &|| calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 2,
            )
            .unwrap_err();
            assert!(matches!(err, Error::Cancelled), "expected cancellation after parking, got {err:?}");
            assert_eq!(std::fs::read(dest.join("strata-poly.exe")).unwrap(), b"old cloud engine 3b1f");
            assert_eq!(std::fs::read(dest.join("keep.txt")).unwrap(), b"old cloud keep 3b1f");
            assert!(!dest.join("new.txt").exists());
            assert!(from.join("new.txt").is_file());
            assert!(replacement_backups(&dest).is_empty());

            let missing = t.path().join("missing-stage");
            let err = replace_into_place_when(
                "move the test folder into place",
                &missing,
                &dest,
                InstallTarget::Engine(EngineId::Polystrata),
                &|| false,
            )
            .unwrap_err();
            assert!(matches!(err, Error::InstallMove { .. }), "expected failed move, got {err:?}");
            assert_eq!(std::fs::read(dest.join("strata-poly.exe")).unwrap(), b"old cloud engine 3b1f");
            assert_eq!(std::fs::read(dest.join("keep.txt")).unwrap(), b"old cloud keep 3b1f");
            assert!(!dest.join("new.txt").exists());
            assert!(replacement_backups(&dest).is_empty());

            replace_into_place_when(
                "move the test folder into place",
                &from,
                &dest,
                InstallTarget::Engine(EngineId::Polystrata),
                &|| false,
            )
            .unwrap();
            assert!(dest.join("new.txt").is_file());
            assert!(!dest.join("keep.txt").exists());
            assert!(replacement_backups(&dest).is_empty());
        });
    }

    #[test]
    fn cloud_marked_target_competitor_keeps_old_copy_and_never_overwrites() {
        use crate::reparse::testing::{with_rule, SyntheticReparse};
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let dest = poly_dest(&lib);
        write_valid_old_engine_build(&dest, "0.1.66", b"old cloud engine 8a44");
        std::fs::write(dest.join("keep.txt"), b"old cloud keep 8a44").unwrap();
        let from = t.path().join("new-stage");
        std::fs::create_dir_all(&from).unwrap();
        std::fs::write(from.join("new.txt"), b"new").unwrap();
        let dest_name = dest.file_name().unwrap().to_string_lossy().to_string();
        let backup_prefix = format!(".{dest_name}.replaced-");
        let rule_prefix = backup_prefix.clone();
        let target = dest.clone();
        let rule = move |p: &Path| {
            if p == target || p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(&rule_prefix)) {
                Some(SyntheticReparse::Tag(TAG_CLOUD))
            } else {
                None
            }
        };
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let race_dest = dest.clone();
        let err = with_rule(rule, || {
            replace_into_place_when(
                "move the test folder into place",
                &from,
                &dest,
                InstallTarget::Engine(EngineId::Polystrata),
                &|| {
                    if calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 2 {
                        std::fs::create_dir_all(&race_dest).unwrap();
                        std::fs::write(race_dest.join("concurrent.txt"), b"competitor keep 8a44").unwrap();
                    }
                    false
                },
            )
            .unwrap_err()
        });
        let backups = replacement_backups(&dest);
        assert_eq!(backups.len(), 1, "the old cloud folder stays in one named recovery copy: {err:?}");
        let backup = &backups[0];
        assert!(backup.file_name().unwrap().to_string_lossy().starts_with('.'));
        match &err {
            Error::InstallNeedsRecovery { destination, backup: named, .. } => {
                assert_eq!(destination.as_path(), dest.as_path());
                assert_eq!(named.as_path(), backup.as_path());
            }
            other => panic!("expected a recovery error naming the old cloud folder, got {other:?}"),
        }
        assert_eq!(std::fs::read(backup.join("strata-poly.exe")).unwrap(), b"old cloud engine 8a44");
        assert_eq!(std::fs::read(backup.join("keep.txt")).unwrap(), b"old cloud keep 8a44");
        assert_eq!(std::fs::read(dest.join("concurrent.txt")).unwrap(), b"competitor keep 8a44");
        assert!(!dest.join("new.txt").exists());
        assert!(from.join("new.txt").is_file());
        assert!(engine_build::installed_builds(&lib, EngineId::Polystrata).is_empty(), "the dot-prefixed recovery copy is not an installed build");
        // Retrying against the competitor refuses it and never touches the recovery copy or the competitor.
        let retry_dest = dest.clone();
        let retry_err = with_rule(move |p: &Path| {
            if p == retry_dest || p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(&backup_prefix)) {
                Some(SyntheticReparse::Tag(TAG_CLOUD))
            } else {
                None
            }
        }, || {
            replace_into_place_when(
                "move the test folder into place",
                &from,
                &dest,
                InstallTarget::Engine(EngineId::Polystrata),
                &|| false,
            )
        })
        .unwrap_err();
        assert!(retry_err.to_string().to_lowercase().contains("not a confirmed"), "{retry_err}");
        assert_eq!(std::fs::read(dest.join("concurrent.txt")).unwrap(), b"competitor keep 8a44");
        assert_eq!(std::fs::read(backup.join("keep.txt")).unwrap(), b"old cloud keep 8a44");
        assert!(from.join("new.txt").is_file());
    }

    #[test]
    fn cloud_marked_target_swapped_during_check_is_restored_and_refused() {
        use crate::reparse::testing::{with_rule, SyntheticReparse};
        let t = tempfile::tempdir().unwrap();
        let dest = t.path().join("dest");
        mark_owned_incomplete_engine_target(&dest);
        std::fs::write(dest.join("keep.txt"), b"old owned 1d90").unwrap();
        let saved = t.path().join("saved-old");
        let from = t.path().join("new-stage");
        std::fs::create_dir_all(&from).unwrap();
        std::fs::write(from.join("new.txt"), b"new").unwrap();
        let dest_name = dest.file_name().unwrap().to_string_lossy().to_string();
        let backup_prefix = format!(".{dest_name}.replaced-");
        let target = dest.clone();
        let rule = move |p: &Path| {
            if p == target || p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(&backup_prefix)) {
                Some(SyntheticReparse::Tag(TAG_CLOUD))
            } else {
                None
            }
        };
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let swap_dest = dest.clone();
        let swap_saved = saved.clone();
        let err = with_rule(rule, || {
            replace_into_place_when(
                "move the test folder into place",
                &from,
                &dest,
                InstallTarget::Engine(EngineId::Polystrata),
                &|| {
                    if calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1 {
                        std::fs::rename(&swap_dest, &swap_saved).unwrap();
                        std::fs::create_dir_all(&swap_dest).unwrap();
                        std::fs::write(swap_dest.join("swapped.txt"), b"swapped person folder 1d90").unwrap();
                    }
                    false
                },
            )
            .unwrap_err()
        });
        let msg = err.to_string();
        assert!(msg.contains(&dest.to_string_lossy().to_string()), "{msg}");
        assert!(msg.to_lowercase().contains("not") || msg.to_lowercase().contains("changed"), "{msg}");
        assert_eq!(std::fs::read(dest.join("swapped.txt")).unwrap(), b"swapped person folder 1d90");
        assert!(!dest.join("new.txt").exists());
        assert!(from.join("new.txt").is_file());
        assert!(replacement_backups(&dest).is_empty());
        assert_eq!(std::fs::read(saved.join("keep.txt")).unwrap(), b"old owned 1d90");
    }

    #[test]
    fn cloud_marked_verified_component_cache_is_reused_while_unknown_tag_is_not_trusted() {
        use crate::reparse::testing;
        let t = tempfile::tempdir().unwrap();
        let downloads = t.path().join("downloads");
        std::fs::create_dir_all(&downloads).unwrap();
        let pinned = vec![3u8; 3000];
        let asset = synthetic_asset("cloud-cache.zip", &pinned);
        let path = downloads.join(asset.name);
        std::fs::write(&path, &pinned).unwrap();
        let total = asset.size;
        let full = (total.saturating_mul(2).saturating_add(512 << 20), total.saturating_mul(3));
        assert_eq!(
            testing::with_tag(&path, TAG_CLOUD, || component_space_needs(std::slice::from_ref(&asset), &downloads)),
            (total.saturating_add(512 << 20), total),
            "a cloud placeholder archive with the exact pinned bytes is a verified cache"
        );
        assert_eq!(
            testing::with_tag(&path, TAG_UNKNOWN, || component_space_needs(std::slice::from_ref(&asset), &downloads)),
            full,
            "an unknown reparse tag is not trusted as a cache"
        );
        assert_eq!(
            testing::with_unreadable(&path, || component_space_needs(std::slice::from_ref(&asset), &downloads)),
            full,
            "an unreadable tag is not trusted as a cache"
        );
    }

    #[cfg(windows)]
    #[test]
    fn cloud_marked_engine_build_at_a_long_path_is_discovered_and_ensured() {
        use crate::reparse::testing;
        let t = tempfile::tempdir().unwrap();
        let mut long = t.path().join("long-library");
        for i in 0..8 {
            long.push(format!("segment-{i}-{}", "x".repeat(24)));
        }
        std::fs::create_dir_all(&long).unwrap();
        let lib = Library::new(long.join("lib"));
        let dest = poly_dest(&lib);
        assert!(dest.as_os_str().len() > 260, "the destination must be a long Windows path: {}", dest.display());
        write_valid_old_engine_build(&dest, "0.1.66", b"long path cloud engine 91cd");
        std::fs::write(dest.join("extra-long.txt"), b"long extra 91cd").unwrap();
        testing::with_tag(&dest, TAG_CLOUD, || {
            let listed = engine_build::installed_builds(&lib, EngineId::Polystrata);
            assert_eq!(listed.len(), 1);
            assert_eq!(listed[0].root, dest);
            let done = install_poly_engine(&lib, &a_poly_engine_zip(), |_| panic!("existing long cloud build must be returned as it is")).unwrap();
            assert_eq!(done.root, dest);
        });
        assert_eq!(std::fs::read(dest.join("strata-poly.exe")).unwrap(), b"long path cloud engine 91cd");
        assert_eq!(std::fs::read(dest.join("extra-long.txt")).unwrap(), b"long extra 91cd");
        assert!(replacement_backups(&dest).is_empty());
        assert!(!lib.engines_dir(EngineId::Polystrata).join(".installing").exists());
    }

    // ---- remote Cloud Files placeholders: metadata-only precheck, then integrity verification ----

    #[test]
    fn a_remote_cloud_component_cache_is_not_read_when_the_budget_refuses() {
        use crate::reparse::testing;
        use std::sync::Arc;
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let dest = component_dir(&lib, Component::PolyControl);
        let archive = lib.downloads_dir().join(assets::POLY_CONTROL.name);
        std::fs::create_dir_all(archive.parent().unwrap()).unwrap();
        let zip = a_poly_control_zip();
        {
            use std::io::Write;
            let mut f = std::fs::File::create(&archive).unwrap();
            f.write_all(&zip).unwrap();
            f.set_len(assets::POLY_CONTROL.size).unwrap();
        }
        let fixture = Arc::new(CachedFixtureDownloader::new(zip.clone()));
        let dl: Arc<dyn Downloader> = fixture.clone();
        let budget = plinth_runtime::budget::Budget::new(t.path().join("ledger"), 1);
        let sink = crate::adapter::NoProgress;
        let ctx = Ctx { lib: &lib, dl: dl.as_ref(), sink: &sink, budget: Some(budget), mirrors: EngineMirrors::none() };
        testing::reset_content_reads();
        let err = testing::with_remote_placeholder(&archive, TAG_CLOUD, || {
            build_component(&ctx, Component::PolyControl, &|_| panic!("the body must not run when the budget refuses"))
        })
        .unwrap_err();
        assert!(matches!(err, Error::Budget(_)), "{err:?}");
        assert_eq!(testing::content_reads(), 0, "a remote cloud placeholder must not have its content opened or hashed before the budget allows it");
        assert_eq!(std::fs::metadata(&archive).unwrap().len(), assets::POLY_CONTROL.size, "the refused precheck leaves the placeholder untouched");
        assert_eq!(&std::fs::read(&archive).unwrap()[..zip.len()], zip.as_slice());
        assert_eq!(fixture.writes(), 0);
        assert!(!dest.exists());
        assert!(!PathBuf::from(format!("{}.partial", dest.display())).exists());
    }

    #[test]
    fn a_remote_cloud_component_cache_is_not_read_when_the_disk_check_refuses() {
        use crate::reparse::testing;
        use std::sync::Arc;
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let dest = component_dir(&lib, Component::PolyControl);
        let archive = lib.downloads_dir().join(assets::POLY_CONTROL.name);
        std::fs::create_dir_all(archive.parent().unwrap()).unwrap();
        let zip = a_poly_control_zip();
        {
            use std::io::Write;
            let mut f = std::fs::File::create(&archive).unwrap();
            f.write_all(&zip).unwrap();
            f.set_len(assets::POLY_CONTROL.size).unwrap();
        }
        let fixture = Arc::new(CachedFixtureDownloader::new(zip.clone()));
        let dl: Arc<dyn Downloader> = fixture.clone();
        let sink = crate::adapter::NoProgress;
        let ctx = Ctx { lib: &lib, dl: dl.as_ref(), sink: &sink, budget: None, mirrors: EngineMirrors::none() };
        testing::reset_content_reads();
        let err = testing::with_remote_placeholder(&archive, TAG_CLOUD, || {
            with_available_space(1, || build_component(&ctx, Component::PolyControl, &|_| panic!("the body must not run when disk space refuses")))
        })
        .unwrap_err();
        assert!(matches!(err, Error::Unsupported(_)) && err.to_string().contains("Not enough free space"), "{err:?}");
        assert_eq!(testing::content_reads(), 0, "a remote cloud placeholder must not have its content opened or hashed before disk space allows it");
        assert_eq!(std::fs::metadata(&archive).unwrap().len(), assets::POLY_CONTROL.size);
        assert_eq!(&std::fs::read(&archive).unwrap()[..zip.len()], zip.as_slice());
        assert_eq!(fixture.writes(), 0);
        assert!(!dest.exists());
        assert!(!PathBuf::from(format!("{}.partial", dest.display())).exists());
    }

    #[test]
    fn a_remote_cloud_component_cache_reserves_the_full_estimate_without_reading() {
        use crate::reparse::testing;
        let t = tempfile::tempdir().unwrap();
        let downloads = t.path().join("downloads");
        std::fs::create_dir_all(&downloads).unwrap();
        let pinned = vec![3u8; 3000];
        let asset = synthetic_asset("remote-cloud-cache.zip", &pinned);
        let path = downloads.join(asset.name);
        std::fs::write(&path, &pinned).unwrap();
        let total = asset.size;
        let full = (total.saturating_mul(2).saturating_add(512 << 20), total.saturating_mul(3));
        testing::reset_content_reads();
        let got = testing::with_remote_placeholder(&path, TAG_CLOUD, || component_space_needs(std::slice::from_ref(&asset), &downloads));
        assert_eq!(got, full, "an online-only placeholder is not a verified local cache; it reserves the full download and unpack need");
        assert_eq!(testing::content_reads(), 0);
        assert_eq!(std::fs::read(&path).unwrap(), pinned);
        // A hydrated/local Cloud Files cache keeps the incremental estimate (checked by the existing cloud cache test).
    }

    #[test]
    fn a_cloud_cache_changing_to_remote_before_content_is_read_is_not_trusted() {
        use crate::reparse::testing::{self, with_rule, SyntheticReparse};
        use std::sync::atomic::{AtomicUsize, Ordering};
        let t = tempfile::tempdir().unwrap();
        let downloads = t.path().join("downloads");
        std::fs::create_dir_all(&downloads).unwrap();
        let pinned = vec![3u8; 3000];
        let asset = synthetic_asset("changing-cloud-cache.zip", &pinned);
        let path = downloads.join(asset.name);
        std::fs::write(&path, &pinned).unwrap();
        let calls = AtomicUsize::new(0);
        let tracked = path.clone();
        let remote = 0x400u32 | 0x0040_0000u32; // FILE_ATTRIBUTE_REPARSE_POINT | RECALL_ON_DATA_ACCESS
        let rule = move |candidate: &Path| {
            if candidate != tracked {
                return None;
            }
            let n = calls.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                Some(SyntheticReparse::Tag(TAG_CLOUD))
            } else {
                Some(SyntheticReparse::TagWithAttributes { tag: TAG_CLOUD, attributes: remote })
            }
        };
        let total = asset.size;
        let full = (total.saturating_mul(2).saturating_add(512 << 20), total.saturating_mul(3));
        testing::reset_content_reads();
        let got = with_rule(rule, || component_space_needs(std::slice::from_ref(&asset), &downloads));
        assert_eq!(got, full, "a cache that becomes an online placeholder before its bytes are opened must use the full estimate");
        assert_eq!(testing::content_reads(), 0, "no content may be read once the residency state changes to remote");
        assert_eq!(std::fs::read(&path).unwrap(), pinned);
    }

    #[test]
    fn a_remote_cloud_component_archive_is_verified_after_the_gate_and_reused_on_success() {
        use crate::reparse::testing;
        use std::sync::Arc;
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let dest = component_dir(&lib, Component::PolyControl);
        let archive = lib.downloads_dir().join(assets::POLY_CONTROL.name);
        std::fs::create_dir_all(archive.parent().unwrap()).unwrap();
        let zip = a_poly_control_zip();
        std::fs::write(&archive, &zip).unwrap();
        let fixture = Arc::new(VerifyingCachedDownloader::new(zip.clone()));
        let dl: Arc<dyn Downloader> = fixture.clone();
        testing::reset_content_reads();
        let dir = testing::with_remote_placeholder(&archive, TAG_CLOUD, || {
            with_ctx(&lib, &Some(dl.clone()), &crate::adapter::NoProgress, |ctx| install_component(ctx, Component::PolyControl))
        })
        .unwrap();
        assert_eq!(dir, dest);
        assert!(receipt_proves(&dest, Component::PolyControl));
        assert_eq!(fixture.reads(), 1, "the archive is read once, after the gate allowed the installation");
        assert_eq!(fixture.writes(), 0, "the verified placeholder bytes are reused without overwriting the file");
        assert_eq!(testing::content_reads(), 1, "the precheck did not open content; only the post-gate verification did");
        assert!(!archive.exists(), "a committed install cleans the archive as before");
    }

    #[test]
    fn a_corrupted_remote_cloud_component_archive_is_reverified_and_replaced_only_after_the_gate() {
        use crate::reparse::testing;
        use std::sync::Arc;
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let dest = component_dir(&lib, Component::PolyControl);
        let archive = lib.downloads_dir().join(assets::POLY_CONTROL.name);
        std::fs::create_dir_all(archive.parent().unwrap()).unwrap();
        let zip = a_poly_control_zip();
        let corrupt = vec![9u8; zip.len()];
        std::fs::write(&archive, &corrupt).unwrap();
        let fixture = Arc::new(VerifyingCachedDownloader::new(zip.clone()));
        let dl: Arc<dyn Downloader> = fixture.clone();
        testing::reset_content_reads();
        let dir = testing::with_remote_placeholder(&archive, TAG_CLOUD, || {
            with_ctx(&lib, &Some(dl.clone()), &crate::adapter::NoProgress, |ctx| install_component(ctx, Component::PolyControl))
        })
        .unwrap();
        assert_eq!(dir, dest);
        assert!(receipt_proves(&dest, Component::PolyControl));
        assert_eq!(fixture.reads(), 1);
        assert_eq!(fixture.writes(), 1, "the corrupted cache was not trusted; verified bytes were fetched after the gate");
        assert_eq!(testing::content_reads(), 1);
        assert!(!archive.exists());
    }

    #[test]
    fn a_remote_cloud_component_archive_is_kept_and_the_old_target_restored_on_cancel() {
        use crate::reparse::testing;
        use std::sync::Arc;
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let dest = component_dir(&lib, Component::PolyControl);
        std::fs::create_dir_all(&dest).unwrap();
        let old_body = b"old component keep while cloud cache cancels";
        std::fs::write(dest.join("keep.txt"), old_body).unwrap();
        let old_digest = digest_of(&dest.join("keep.txt"));
        let archive = lib.downloads_dir().join(assets::POLY_CONTROL.name);
        std::fs::create_dir_all(archive.parent().unwrap()).unwrap();
        let zip = a_poly_control_zip();
        std::fs::write(&archive, &zip).unwrap();
        let effect_dest = dest.clone();
        let fixture = Arc::new(VerifyingCachedDownloader::new(zip.clone()).with_effect(move || {
            write_valid_old_component(&effect_dest, Component::PolyControl);
        }));
        let dl: Arc<dyn Downloader> = fixture.clone();
        let sink = CancelWhenMissing(dest.clone());
        testing::reset_content_reads();
        let err = testing::with_remote_placeholder(&archive, TAG_CLOUD, || {
            with_ctx(&lib, &Some(dl.clone()), &sink, |ctx| install_component(ctx, Component::PolyControl))
        })
        .unwrap_err();
        assert!(matches!(err, Error::Cancelled), "expected cancellation at the replacement boundary, got {err:?}");
        assert_eq!(testing::content_reads(), 1, "only the post-gate verification read the placeholder");
        assert_eq!(fixture.reads(), 1);
        assert_eq!(fixture.writes(), 0);
        assert_eq!(std::fs::read(dest.join("keep.txt")).unwrap(), old_body);
        assert_eq!(digest_of(&dest.join("keep.txt")), old_digest);
        assert!(receipt_proves(&dest, Component::PolyControl), "the old receipted component is restored");
        assert!(!poly_control_root(&dest).exists(), "no new component files were published");
        assert_eq!(std::fs::read(&archive).unwrap(), zip, "the verified archive is kept for the retry");
        assert!(replacement_backups(&dest).is_empty());
        assert!(!PathBuf::from(format!("{}.partial", dest.display())).exists());
    }

    #[test]
    fn a_protected_component_cache_is_left_in_place_and_never_overwritten_or_removed() {
        use crate::reparse::testing;
        use std::sync::Arc;
        for (why, unreadable) in [("unknown reparse tag", false), ("unreadable metadata", true)] {
            let t = tempfile::tempdir().unwrap();
            let lib = Library::new(t.path().join("lib"));
            let dest = component_dir(&lib, Component::PolyControl);
            let archive = lib.downloads_dir().join(assets::POLY_CONTROL.name);
            std::fs::create_dir_all(archive.parent().unwrap()).unwrap();
            let zip = a_poly_control_zip();
            std::fs::write(&archive, &zip).unwrap();
            let fixture = Arc::new(CachedFixtureDownloader::new(zip.clone()));
            let dl: Arc<dyn Downloader> = fixture.clone();
            testing::reset_content_reads();
            let attempt = || {
                with_ctx(&lib, &Some(dl.clone()), &crate::adapter::NoProgress, |ctx| install_component(ctx, Component::PolyControl))
            };
            let res = if unreadable {
                testing::with_unreadable(&archive, attempt)
            } else {
                testing::with_tag(&archive, TAG_UNKNOWN, attempt)
            };
            let err = res.unwrap_err();
            assert!(err.to_string().contains(&archive.to_string_lossy().to_string()), "{why}: {err}");
            assert_eq!(testing::content_reads(), 0, "{why}: the precheck must not read protected cache content");
            assert_eq!(std::fs::read(&archive).unwrap(), zip, "{why}: the protected cache path is untouched");
            assert_eq!(fixture.writes(), 0, "{why}: no downloader overwrites it");
            assert!(!dest.exists(), "{why}: nothing is installed from it");
            assert!(!PathBuf::from(format!("{}.partial", dest.display())).exists(), "{why}");
        }
    }

}
