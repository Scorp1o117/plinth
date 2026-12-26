//! KVMem × PolyStrata adapter: an explicit, in-place import of the reviewed Windows package.
//!
//! This adapter does not download or update KVMem and does not modify the unpacked package.
//! It records the package by reference under `<library>/engines/kvmem/`, plans GGUF files in
//! place, and starts the package's own packaged Python and `tools/polystrata/server.py` with
//! the reviewed launcher flags. Every run gets a cleared environment and private state
//! folders under its own run folder, so ordinary PolyStrata's `%LOCALAPPDATA%\PolyStrata` and
//! KVMem's tokenizer cache are never shared with the user's profile or another distribution.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::adapter::{EngineAdapter, Progress, SideInputs};
use crate::engine_build::{
    installed_builds, installed_from, lock_destination, write_referenced, BuildMeta, LinkItem,
};
use crate::error::{Error, Result};
use crate::gpuplan::{GpuPlan, Supported};
use crate::hardware::{Devices, GpuSet, GpuVendor, HardwareFacts};
use crate::library::Library;
use crate::qwen4;
use crate::supervisor::free_port;
use crate::types::*;

use super::identity::{
    self, inspect_package, PackageInfo, PACKAGE_VERSION, PUBLISHER, PYTHON_REL, SOURCE_REL,
    WORKER_REL, WRAPPER_REL,
};
use super::TokenRequest;

/// Default context lengths for the three existing presets. The user's explicit context always
/// wins; these mirror the reviewed KVMem launcher's safe defaults rather than ordinary
/// PolyStrata's verified 1,536-token floor.
pub fn context_for(preset: PresetId, opts: &LaunchOptions) -> u32 {
    opts.context.unwrap_or(match preset {
        PresetId::LongContext => 131_072,
        PresetId::LowVram => 16_384,
        PresetId::Balanced => 65_536,
    })
}

/// The launcher parameters resolved from Plinth's defaults and the user's prefill choice.
/// `TokenRequest` keeps the original request in argv and reports the legacy projection separately.
fn token_request(opts: &LaunchOptions, context: u32) -> Result<TokenRequest> {
    const BLOCK: u32 = 32;
    const BUDGET_CAP: u32 = 32_768;
    if context == 0 || context > i32::MAX as u32 {
        return Err(Error::Unsupported(format!(
            "KVMem's context must be between 3 and {} tokens; this launch asks for {context}.",
            i32::MAX
        )));
    }
    let align = |n: u32| n - n % BLOCK;
    let min_context = BLOCK * 3;
    if context < min_context {
        return Err(Error::Unsupported(format!(
            "KVMem's KV block is {BLOCK} tokens; a context of {context} is too small to hold two budget blocks and one reserve block."
        )));
    }
    let reserve = align(context / 4).max(BLOCK).min(2_048);
    let budget = align(context - reserve).min(BUDGET_CAP).max(2 * BLOCK);
    let prefill_default = 1_024.min(reserve);
    let prefill = opts.tuning.prefill.unwrap_or(prefill_default);
    if prefill == 0 || prefill > i32::MAX as u32 {
        return Err(Error::Unsupported(format!(
            "KVMem's prefill must be between 1 and {} tokens; this launch asks for {prefill}.",
            i32::MAX
        )));
    }
    let request = TokenRequest {
        block: BLOCK,
        budget,
        reserve,
        prefill,
    };
    let Some(projected) = request.legacy_estimate() else {
        return Err(Error::Unsupported("KVMem's KV block size is not one of 32 or 64.".into()));
    };
    if u64::from(projected.budget) + u64::from(projected.reserve) > u64::from(context) {
        return Err(Error::Unsupported(
            "KVMem's aligned budget plus reserve does not fit the requested context.".into(),
        ));
    }
    Ok(request)
}

fn kv_type_word(opts: &LaunchOptions) -> Result<&'static str> {
    let Some(kind) = opts.tuning.cache_type else {
        return Ok("f16");
    };
    kind.check_for(EngineId::Kvmem).map_err(Error::Unsupported)?;
    match kind {
        CacheType::F16 => Ok("f16"),
        CacheType::Q8_0 => Ok("q8_0"),
        other => Err(Error::Unsupported(format!(
            "KVMem's reviewed --kv-type takes f16 or q8_0 here; this launch asks for {}. Choose f16 or q8_0 for KVMem.",
            other.as_str()
        ))),
    }
}

fn valid_cuda_uuid(value: &str) -> bool {
    let Some(rest) = value.strip_prefix("GPU-") else {
        return false;
    };
    (8..=64).contains(&rest.len()) && rest.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

/// One card for this single-card distribution. The launcher's `--gpu` is a CUDA UUID for
/// NVIDIA packages and a vendor ordinal for HIP packages; an explicit wrong-vendor or missing
/// card is reported instead of silently substituted.
fn device_plan(
    build: &InstalledBuild,
    opts: &LaunchOptions,
    hw: &HardwareFacts,
) -> Result<(String, GpuPlan)> {
    if opts.force_cpu {
        return Err(Error::Unsupported(
            "KVMem v0.20.poly2 has no CPU-only launch; choose a graphics card.".into(),
        ));
    }
    let backend = build.build.backend;
    let vendor = backend.gpu_vendor().ok_or_else(|| {
        Error::Unsupported(format!(
            "KVMem v0.20.poly2 has no {} launch package; it ships NVIDIA CUDA and AMD HIP packages only.",
            backend.label()
        ))
    })?;
    let requested = opts.tuning.devices.clone().unwrap_or(Devices::Auto);
    if let Devices::Cards(want) = &requested {
        for n in want {
            match hw.gpus.get(*n) {
                Some(g) if g.vendor == vendor => {}
                Some(g) => {
                    return Err(Error::Unsupported(format!(
                        "card {} ({}) cannot run this KVMem {} package; choose a {} card, or let Plinth choose automatically.",
                        n + 1,
                        g.name,
                        backend.label(),
                        crate::gpuplan::vendor_word(Some(vendor))
                    )))
                }
                None => {
                    return Err(Error::Unsupported(format!(
                        "card {} is not on this PC's hardware list; choose an installed {} card for KVMem.",
                        n + 1,
                        crate::gpuplan::vendor_word(Some(vendor))
                    )))
                }
            }
        }
    }
    let (cards, cpu_ignored) = hw.launch_gpus(&requested, Some(vendor), false, true);
    let candidates = if cpu_ignored {
        hw.select_gpus(&Devices::Auto, Some(vendor))
    } else {
        cards
    };
    if candidates.indices.is_empty() {
        return Err(Error::Unsupported(format!(
            "KVMem v0.20.poly2's {} package needs a {} graphics card; none matching was found on this PC.",
            backend.label(),
            crate::gpuplan::vendor_word(Some(vendor))
        )));
    }
    let best = hw
        .best_card(&candidates, Some(vendor), Some(vendor))
        .unwrap_or(candidates.indices[0]);
    let card = hw.gpus.get(best).ok_or_else(|| {
        Error::Unsupported("the selected graphics card is not in the hardware facts.".into())
    })?;
    let arg = if backend.is_cuda() {
        card.uuid
            .as_deref()
            .filter(|uuid| valid_cuda_uuid(uuid))
            .ok_or_else(|| {
                Error::Unsupported(format!(
                    "KVMem's CUDA launcher needs the UUID of {}; Plinth's hardware facts did not carry it. Refresh the hardware profile and plan again.",
                    card.name
                ))
            })?
            .to_string()
    } else {
        let one = GpuSet {
            indices: vec![best],
        };
        hw.vendor_indices(&one)
            .first()
            .map(usize::to_string)
            .ok_or_else(|| Error::Unsupported(format!("cannot map {} to a HIP device ordinal.", card.name)))?
    };
    let mut plan = GpuPlan::one_of(
        requested.clone(),
        Supported::OneDevice { flag: "--gpu" },
        best,
        vec!["--gpu".into(), arg.clone()],
    );
    if cpu_ignored {
        plan = plan.with_note(
            "KVMem runs on a graphics card only, so the CPU-only choice is not applied; this launch uses one matching card.",
        );
    }
    let suitable = hw.suitable_gpus(Some(vendor)).len();
    if candidates.len() > 1 || (matches!(requested, Devices::Auto) && suitable > 1) {
        plan = plan.with_note(format!(
            "KVMem v0.20.poly2's package describes one graphics card (BUILD-INFO gpu_count=1); this launch uses {} and leaves the other card(s) idle.",
            card.name
        ));
    }
    Ok((arg, plan))
}

/// Resolve a relative caller path against the current working directory without following links, so the
/// package's own symlink/reparse checks still see the folder the caller named.
fn absolute_path(path: &Path) -> Result<PathBuf> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        std::path::absolute(path).map_err(|e| {
            Error::Unsupported(format!(
                "cannot resolve the relative path {} against the current working directory: {e}",
                path.display()
            ))
        })
    }
}

fn component_path(build: &InstalledBuild, key: &str) -> Result<PathBuf> {
    build
        .components
        .get(key)
        .cloned()
        .ok_or_else(|| {
            Error::Unsupported(format!(
                "The KVMem build in {} has no recorded {key}; import the reviewed package again.",
                build.root.display()
            ))
        })
}

fn validate_installed(build: &InstalledBuild) -> Result<PackageInfo> {
    if build.build.engine != EngineId::Kvmem {
        return Err(Error::Unsupported("this build is not a KVMem build".into()));
    }
    let root = component_path(build, "package_root")?;
    let info = inspect_package(&root).map_err(|why| {
        Error::Unsupported(format!(
            "The KVMem package in {} no longer matches the reviewed release: {why} Nothing was started; import the package again.",
            root.display()
        ))
    })?;
    if info.backend != build.build.backend || info.version != build.build.version.trim_start_matches('v')
    {
        return Err(Error::Unsupported(format!(
            "The KVMem build record says {} {} but the package at {} identifies itself as {} {}; import the reviewed package again.",
            build.build.version,
            build.build.backend.label(),
            root.display(),
            info.version,
            info.backend.label()
        )));
    }
    for (key, rel, want_dir) in [
        ("python", PYTHON_REL, false),
        ("wrapper", WRAPPER_REL, false),
        ("source_dir", SOURCE_REL, true),
        ("worker", WORKER_REL, false),
        ("runtime_dir", "workers/polystrata", true),
    ] {
        let recorded = component_path(build, key)?;
        let expected = root.join(rel);
        let same = match (recorded.canonicalize(), expected.canonicalize()) {
            (Ok(a), Ok(b)) => a == b,
            _ => false,
        };
        let correct_kind = if want_dir { expected.is_dir() } else { expected.is_file() };
        if !same || !correct_kind {
            return Err(Error::Unsupported(format!(
                "The KVMem build's {key} component {} is not the package's own {}; import the package again.",
                recorded.display(),
                expected.display()
            )));
        }
    }
    let python = component_path(build, "python")?;
    let same_python = match (build.server_exe.canonicalize(), python.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    };
    if !same_python {
        return Err(Error::Unsupported(
            "The KVMem build's Python executable is not the one recorded in its package; import it again."
                .into(),
        ));
    }
    Ok(info)
}

fn package_components(root: &Path) -> BTreeMap<String, PathBuf> {
    BTreeMap::from([
        ("package_root".to_string(), root.to_path_buf()),
        ("python".to_string(), root.join(PYTHON_REL)),
        ("wrapper".to_string(), root.join(WRAPPER_REL)),
        ("source_dir".to_string(), root.join(SOURCE_REL)),
        ("worker".to_string(), root.join(WORKER_REL)),
        ("runtime_dir".to_string(), root.join("workers/polystrata")),
    ])
}

/// The fixed public dependency observations from the reviewed v0.20.poly2 packages. They are
/// warnings only: no install, downgrade, borrowed stock PolyStrata file or weakened TLS.
const DEPENDENCY_WARNING: &str = "The reviewed KVMem v0.20.poly2 packages declare Pillow 13.0.0, certifi 2026.10.19 and truststore 0.10.5 while shipping older or no standalone copies (observed 12.3.0, 2026.7.22, and pip's vendored copy only). Plinth records this warning and does not install, downgrade, borrow ordinary PolyStrata files or weaken TLS; the engine decides at start.";

pub struct KvmemAdapter {
    library: Library,
    scan_dirs: Vec<(PathBuf, String)>,
}

impl KvmemAdapter {
    pub fn new(library: Library) -> Self {
        Self {
            library,
            scan_dirs: Vec::new(),
        }
    }

    pub fn library(&self) -> &Library {
        &self.library
    }

    pub fn with_scan_dir(mut self, dir: impl Into<PathBuf>, origin: impl Into<String>) -> Self {
        let dir = dir.into();
        // The scan folder is fixed relative to the caller's original working directory; the launch child later
        // runs in a different directory. Keep the lexical path (do not resolve a symlinked package root).
        let dir = std::path::absolute(&dir).unwrap_or(dir);
        if !self.scan_dirs.iter().any(|(d, _)| d == &dir) {
            self.scan_dirs.push((dir, origin.into()));
        }
        self
    }

    fn scan(&self) -> (Vec<FoundBuild>, Vec<RejectedBuild>) {
        let mut found = Vec::new();
        let mut rejected = Vec::new();
        let mut candidates: Vec<(PathBuf, String)> = Vec::new();
        for (root, origin) in &self.scan_dirs {
            let Ok(root) = absolute_path(root) else {
                continue;
            };
            if !root.is_dir() {
                continue;
            }
            for server in crate::engine_build::find_files(&root, "server.py", 5) {
                let path_text = server.to_string_lossy().replace('\\', "/");
                if !path_text.ends_with("tools/polystrata/server.py") {
                    continue;
                }
                let Some(candidate) = server
                    .parent()
                    .and_then(Path::parent)
                    .and_then(Path::parent)
                else {
                    continue;
                };
                if candidates.iter().any(|(p, _)| p == candidate) {
                    continue;
                }
                candidates.push((candidate.to_path_buf(), origin.clone()));
            }
        }
        candidates.sort_by(|a, b| a.0.cmp(&b.0));
        for (root, origin) in candidates {
            match inspect_package(&root) {
                Ok(info) => {
                    if found.iter().any(|f: &FoundBuild| f.root == root) {
                        continue;
                    }
                    let server_exe = root.join(PYTHON_REL);
                    found.push(FoundBuild {
                        engine: EngineId::Kvmem,
                        version: info.version.to_string(),
                        backend: info.backend,
                        root: root.clone(),
                        server_exe,
                        commit: Some(info.source_revision.to_string()),
                        origin,
                        size_bytes: crate::engine_build::tree_size(&root),
                        components: package_components(&root),
                        recognition: Some(format!(
                            "KVMem {} ({}) · Windows x64 · {} · PolyStrata {}",
                            info.release,
                            PUBLISHER,
                            info.variant.target(),
                            info.upstream
                        )),
                        missing: Vec::new(),
                    });
                }
                Err(reason) => rejected.push(RejectedBuild {
                    engine: EngineId::Kvmem,
                    exe: Some(root.join(PYTHON_REL)).filter(|p| p.is_file()),
                    root,
                    origin,
                    reason,
                }),
            }
        }
        found.sort_by(|a, b| {
            crate::engine_build::version_cmp(&b.version, &a.version).then_with(|| a.root.cmp(&b.root))
        });
        (found, rejected)
    }

    fn launch_env() -> BTreeMap<String, String> {
        let run = RUN_DIR;
        let mut env = BTreeMap::new();
        for key in [
            "HOME",
            "USERPROFILE",
            "APPDATA",
            "LOCALAPPDATA",
            "TEMP",
            "TMP",
            "XDG_CACHE_HOME",
            "HF_HOME",
            "HF_HUB_CACHE",
            "TRANSFORMERS_CACHE",
            "TORCH_HOME",
        ] {
            env.insert(key.to_string(), run.to_string());
        }
        let system_root = std::env::var("SystemRoot")
            .or_else(|_| std::env::var("WINDIR"))
            .ok()
            .filter(|s| Path::new(s).is_absolute())
            .unwrap_or_else(|| if cfg!(windows) { r"C:\Windows".to_string() } else { "/".to_string() });
        let path = if cfg!(windows) {
            PathBuf::from(&system_root)
                .join("System32")
                .to_string_lossy()
                .into_owned()
        } else {
            "/usr/bin:/bin".to_string()
        };
        env.insert("PATH".to_string(), path);
        if cfg!(windows) {
            env.insert("SYSTEMROOT".to_string(), system_root.clone());
            env.insert("WINDIR".to_string(), system_root);
        }
        for (key, value) in [
            ("PYTHONDONTWRITEBYTECODE", "1"),
            ("PYTHONNOUSERSITE", "1"),
            ("PYTHONUTF8", "1"),
            ("KVMEM_NO_UPDATE_CHECK", "1"),
            ("DO_NOT_TRACK", "1"),
            ("HF_HUB_OFFLINE", "1"),
            ("TRANSFORMERS_OFFLINE", "1"),
        ] {
            env.insert(key.to_string(), value.to_string());
        }
        env
    }

    fn spec_of(&self, prepared: &Prepared, preset: &Preset, gpu_arg: &str) -> LaunchSpec {
        let build = &prepared.build;
        let alias = prepared
            .options
            .alias
            .clone()
            .unwrap_or_else(|| prepared.model.name.clone());
        let package_root = component_path(build, "package_root")
            .unwrap_or_else(|_| build.root.clone());
        let python = build.server_exe.clone();
        let wrapper = component_path(build, "wrapper")
            .unwrap_or_else(|_| package_root.join(WRAPPER_REL));
        let source = component_path(build, "source_dir")
            .unwrap_or_else(|_| package_root.join(SOURCE_REL));
        let worker = component_path(build, "worker")
            .unwrap_or_else(|_| package_root.join(WORKER_REL));
        let context = context_for(preset.id, &prepared.options);
        // The run folder is this launch's cwd, so a model opened through a relative CLI argument must be fixed to
        // the caller's original directory before it is handed to the packaged launcher.
        let model_path = std::path::absolute(prepared.model.first())
            .unwrap_or_else(|_| prepared.model.first().to_path_buf());
        let request = token_request(&prepared.options, context).unwrap_or(TokenRequest {
            block: 32,
            budget: 32_768,
            reserve: 2_048,
            prefill: 1_024,
        });
        let backend = build.build.backend;
        let mut args = vec![wrapper.to_string_lossy().into_owned()];
        macro_rules! push {
            ($flag:expr, $value:expr $(,)?) => {{
                args.push($flag.to_string());
                args.push($value);
            }};
        }
        push!("--source", source.to_string_lossy().into_owned());
        push!("--worker", worker.to_string_lossy().into_owned());
        push!("--model", model_path.to_string_lossy().into_owned());
        push!("--backend", identity::Variant::from_backend(backend).map(|v| v.launcher_backend()).unwrap_or(if backend.is_hip() { "hip" } else { "cuda" }).to_string());
        push!("--gpu", gpu_arg.to_string());
        push!("--model-alias", alias.clone());
        push!("--host", "127.0.0.1".to_string());
        push!("--port", prepared.port.to_string());
        push!(
            "--log",
            PathBuf::from(RUN_DIR)
                .join("native.log")
                .to_string_lossy()
                .into_owned(),
        );
        push!("--context", context.to_string());
        args.extend(request.args());
        push!("--host-mib", "12288".to_string());
        push!("--kv-type", kv_type_word(&prepared.options).unwrap_or("f16").to_string());
        push!("--draft-method", "none".to_string());
        push!("--mtp-drafts", "0".to_string());
        push!("--retained-sessions", "1".to_string());
        args.push("--no-history-reuse".to_string());
        if let Some(mib) = prepared.options.tuning.vram_reserve_mib {
            if (256..=65_536).contains(&mib) {
                push!("--vram-reserve-mib", mib.to_string());
            }
        }
        if !prepared.options.extra_args.is_empty() {
            args.push("--".to_string());
            args.extend(prepared.options.extra_args.iter().cloned());
        }
        LaunchSpec {
            engine: EngineId::Kvmem,
            command: python,
            args,
            env: Self::launch_env(),
            env_clear: true,
            cwd: PathBuf::from(RUN_DIR),
            endpoint: Endpoint {
                port: prepared.port,
                health_path: "/health".into(),
                alias,
            },
            files: Vec::new(),
        }
    }
}

impl EngineAdapter for KvmemAdapter {
    fn id(&self) -> EngineId {
        EngineId::Kvmem
    }

    fn probe_support(&self, hw: &HardwareFacts) -> Support {
        if cfg!(not(windows)) {
            return Support {
                level: SupportLevel::Unsupported,
                reasons: vec![
                    "The reviewed KVMem v0.20.poly2 releases are Windows x64 packages; Plinth does not claim a Linux package.".into(),
                ],
                warnings: Vec::new(),
            };
        }
        let has_nvidia = hw.gpus.iter().any(|g| g.vendor == GpuVendor::Nvidia);
        let has_amd = hw.gpus.iter().any(|g| g.vendor == GpuVendor::Amd);
        if !has_nvidia && !has_amd {
            return Support {
                level: SupportLevel::Unsupported,
                reasons: vec![
                    "KVMem v0.20.poly2 ships NVIDIA CUDA and AMD HIP Windows packages only; no matching graphics card was found.".into(),
                ],
                warnings: Vec::new(),
            };
        }
        Support {
            level: SupportLevel::Works,
            reasons: vec![
                "KVMem × PolyStrata is an independent kvmem/kvmem distribution (v0.20.poly2, PolyStrata v0.2.20-poly.13). Import an unpacked package in place; Plinth does not download, update or modify it, and starts it through its own packaged launcher with isolated run state.".into(),
            ],
            warnings: Vec::new(),
        }
    }

    fn probe_model(&self, model: &ModelFiles, hw: &HardwareFacts) -> Support {
        let first = model.first();
        if !first
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("gguf"))
        {
            return Support {
                level: SupportLevel::Unsupported,
                reasons: vec![format!(
                    "KVMem × PolyStrata reads GGUF files in place; {} is not a .gguf file.",
                    first.display()
                )],
                warnings: Vec::new(),
            };
        }
        let mut support = self.probe_support(hw);
        if support.level == SupportLevel::Unsupported {
            return support;
        }
        let arch = model.facts.architecture.as_deref().unwrap_or("unknown");
        if !matches!(
            arch,
            "qwen4exp" | "qwen35moe" | "gemma4" | "inkling2" | "inkling2_loop"
        ) {
            support.warnings.push(format!(
                "KVMem v0.20.poly2 documents qwen4exp, qwen35moe, gemma4 and Inkling 2 Mini; this file says {arch:?}. Plinth keeps the explicit choice and lets the engine decide."
            ));
        }
        support
    }

    fn discover_existing(&self) -> Vec<FoundBuild> {
        self.scan().0
    }

    fn discover_existing_readonly(&self) -> Vec<FoundBuild> {
        self.scan().0
    }

    fn discover_with_rejected(&self) -> (Vec<FoundBuild>, Vec<RejectedBuild>) {
        self.scan()
    }

    fn recommend_build(&self, _hw: &HardwareFacts) -> Option<BuildRef> {
        // Never download: KVMem is imported explicitly from an unpacked reviewed package.
        None
    }

    fn install(&self, _version: &BuildRef, _sink: &dyn Progress) -> Result<InstalledBuild> {
        Err(Error::Unsupported(
            "KVMem v0.20.poly2 is not downloaded by Plinth. Unpack the reviewed kvmem/kvmem Windows x64 package, then import its folder in place (`plinth engine import --engine kvmem --scan <folder>`).".into(),
        ))
    }

    fn import(&self, found: &FoundBuild, _sink: &dyn Progress) -> Result<InstalledBuild> {
        if found.engine != EngineId::Kvmem {
            return Err(Error::Unsupported("this build is not a KVMem build".into()));
        }
        let root = absolute_path(&found.root)?;
        let info = inspect_package(&root).map_err(|why| {
            Error::Unsupported(format!(
                "The KVMem package in {} is not the reviewed release: {why}",
                root.display()
            ))
        })?;
        if found.version != info.version || found.backend != info.backend {
            return Err(Error::Unsupported(format!(
                "the scanned KVMem build at {} changed before import; scan the folder again.",
                root.display()
            )));
        }
        let build = BuildRef {
            engine: EngineId::Kvmem,
            version: info.version.to_string(),
            backend: info.backend,
        };
        let dir_name = build.dir_name();
        let _destination = lock_destination(&self.library, EngineId::Kvmem, &dir_name)?;
        let dest = self.library.build_dir(EngineId::Kvmem, &dir_name);
        if dest.exists() {
            let Some(done) = installed_from(&dest) else {
                return Err(Error::ImportConflict(format!(
                    "the KVMem registration '{}' already exists in {} but its record cannot be read; it was left untouched. Remove or repair that record before importing {}.",
                    dir_name,
                    dest.display(),
                    found.root.display()
                )));
            };
            let expected_server = root.join(PYTHON_REL);
            let same = match (done.server_exe.canonicalize(), expected_server.canonicalize()) {
                (Ok(a), Ok(b)) => a == b,
                _ => done.server_exe == expected_server,
            };
            if same {
                return Ok(done);
            }
            return Err(Error::ImportConflict(format!(
                "the KVMem registration '{}' already references {}. Importing {} would replace that registration while leaving both packages on disk. Remove the old registration first, or keep only one package of that variant.",
                dir_name,
                done.server_exe.display(),
                root.display()
            )));
        }
        let items = vec![LinkItem {
            from: root.clone(),
            to: PathBuf::from("."),
        }];
        let meta = BuildMeta {
            build,
            commit: Some(info.source_revision.to_string()),
            server_exe_rel: PathBuf::from(PYTHON_REL),
            linked_components: Vec::new(),
            external_components: package_components(&root).into_iter().collect(),
            library_components: Vec::new(),
            imported_from: root.clone(),
        };
        let written = write_referenced(&dest, &meta, &items);
        if written.is_err() {
            // This destination did not exist before this import and is still under its lock. Never leave a
            // partial/unreadable registration behind; an existing record was handled above and left untouched.
            let _ = std::fs::remove_dir_all(&dest);
        }
        written
    }

    fn installed(&self) -> Vec<InstalledBuild> {
        installed_builds(&self.library, EngineId::Kvmem)
    }

    fn presets(&self) -> Vec<Preset> {
        vec![
            Preset {
                id: PresetId::Balanced,
                label: "Balanced · 64K".into(),
                summary: "64K context with KVMem's reviewed defaults: 32-token blocks, 32K resident budget, 2K generation reserve and 1K prefill in one retained history.".into(),
            },
            Preset {
                id: PresetId::LongContext,
                label: "Long context · 128K".into(),
                summary: "128K context cap with the same resident budget and reserve; the KVMem worker and model decide what actually fits.".into(),
            },
            Preset {
                id: PresetId::LowVram,
                label: "Low video memory · 16K".into(),
                summary: "16K context and proportionally smaller KV defaults for a smaller model or tighter card; it is a request, not a resource gate.".into(),
            },
        ]
    }

    fn supports_vision(&self) -> bool {
        // Minimal increment: text only. The wrapper's vision flags are not guessed or passed.
        false
    }

    fn side_inputs(&self) -> SideInputs {
        SideInputs::NONE
    }

    fn gpu_plan(
        &self,
        build: &InstalledBuild,
        _model: &ModelFiles,
        hw: &HardwareFacts,
        opts: &LaunchOptions,
    ) -> GpuPlan {
        match device_plan(build, opts, hw) {
            Ok((_, plan)) => plan,
            Err(e) => GpuPlan::engine_chooses(
                opts.tuning.devices.clone().unwrap_or(Devices::Auto),
                Supported::Unknown,
                e.to_string(),
                GpuSet::default(),
                Vec::new(),
            ),
        }
    }

    fn plan(&self, model: &ModelFiles, opts: &LaunchOptions) -> Result<PrepPlan> {
        check_extra_args_for(EngineId::Kvmem, false, &opts.extra_args).map_err(Error::Unsupported)?;
        if !model
            .first()
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("gguf"))
        {
            return Err(Error::Unsupported(format!(
                "KVMem × PolyStrata reads GGUF files in place; {} is not a .gguf file.",
                model.first().display()
            )));
        }
        qwen4::require_gguf("KVMem × PolyStrata", model).map_err(Error::Unsupported)?;
        let build = crate::engine_build::selected_build(
            &self.library,
            EngineId::Kvmem,
            opts.build.as_ref(),
        )
        .ok_or_else(|| Error::NoBuild {
            engine: "KVMem".into(),
        })?;
        let info = validate_installed(&build)?;
        if let Some(mib) = opts.tuning.vram_reserve_mib {
            if !(256..=65_536).contains(&mib) {
                return Err(Error::Unsupported(format!(
                    "KVMem's reviewed launcher takes --vram-reserve-mib between 256 and 65536; this launch asks for {mib}."
                )));
            }
        }
        let _ = kv_type_word(opts)?;
        let preset = PresetId::Balanced;
        let context = context_for(preset, opts);
        let request = token_request(opts, context)?;
        let mut warnings = Vec::new();
        warnings.push("KVMem v0.20.poly2 is an independent custom PolyStrata distribution. Real package imports, execution, serving, cancellation and inference have not been verified by Plinth here; this explicit start is left to the engine.".to_string());
        warnings.push("KVMem has no trusted publisher signature chain in this increment: the explicit import trusts the unpacked package folder you choose, checks its reviewed release metadata and file table, and never turns that into an install trust source.".to_string());
        warnings.push(DEPENDENCY_WARNING.to_string());
        let pairing = crate::vision::resolve(model.first(), opts.mmproj.as_ref());
        if pairing.file.is_some() {
            warnings.push("KVMem's minimal text adapter does not pass a vision projector or picture reader; the projector found for this model is left unused and no image request is sent to the engine.".to_string());
        }
        let arch = model.facts.architecture.as_deref().unwrap_or("unknown");
        if !matches!(
            arch,
            "qwen4exp" | "qwen35moe" | "gemma4" | "inkling2" | "inkling2_loop"
        ) {
            warnings.push(format!(
                "KVMem v0.20.poly2 documents qwen4exp, qwen35moe, gemma4 and Inkling 2 Mini; this file says {arch:?}. Plinth keeps the explicit choice and lets the engine decide."
            ));
        }
        if let Some(w) = opts.tuning.ignored_warning(EngineId::Kvmem, false) {
            warnings.push(w);
        }
        if let Some(projected) = request.legacy_estimate() {
            for (name, before, after) in [
                ("budget", request.budget, projected.budget),
                ("reserve", request.reserve, projected.reserve),
                ("prefill", request.prefill, projected.prefill),
            ] {
                if before != after {
                    warnings.push(format!(
                        "KVMem's launcher projection for {name}: requested {before}, expected {after}; the original argv value is preserved and the engine prints the change."
                    ));
                }
            }
        }
        warnings.push("KVMem has no verified --offline CLI pass-through; Plinth clears inherited environment variables, sets HF_HUB_OFFLINE=1, TRANSFORMERS_OFFLINE=1 and KVMEM_NO_UPDATE_CHECK=1, and keeps state under this run folder, but host network isolation is still required.".into());
        let root_text = build
            .components
            .get("package_root")
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        if !root_text.is_ascii()
            || !model.first().to_string_lossy().is_ascii()
            || !self.library.root().to_string_lossy().is_ascii()
        {
            warnings.push("KVMem's documentation asks for short ASCII paths; Plinth preserves your explicit package/model/library path without moving files.".into());
        }
        let steps = vec![
            format!(
                "Read the GGUF in place: {} (no conversion, copy or move).",
                model.first().display()
            ),
            format!(
                "Start KVMem {} ({}) through the package's own runtime/python/python.exe and tools/polystrata/server.py.",
                info.version,
                info.variant.target()
            ),
            "The engine exports its tokenizer into a private cache under this run folder on start; nothing is downloaded from the network.".into(),
            "HOME, APPDATA, LOCALAPPDATA, TEMP/TMP and model/tokenizer caches point at this run folder; inherited environment variables are cleared.".into(),
        ];
        Ok(PrepPlan {
            engine: EngineId::Kvmem,
            model: model.clone(),
            options: opts.clone(),
            build,
            steps,
            extra_disk_bytes: 0,
            warnings,
            derived: None,
            write_cap: None,
            input_identity: Some(qwen4::input_identity(&self.library, model)),
            native_pack: None,
        })
    }

    fn plan_for_hardware(&self, model: &ModelFiles, opts: &LaunchOptions, hw: &HardwareFacts) -> Result<PrepPlan> {
        let mut plan = self.plan(model, opts)?;
        let (_, device) = device_plan(&plan.build, opts, hw)?;
        for note in device.notes {
            if !plan.warnings.contains(&note) {
                plan.warnings.push(note);
            }
        }
        Ok(plan)
    }

    fn resolve_inputs(&self, plan: PrepPlan, sink: &dyn Progress) -> Result<PrepPlan> {
        qwen4::resolve_content(&self.library, &plan.model, sink)?;
        let mut fresh = self.plan(&plan.model, &plan.options)?;
        fresh.write_cap = plan.write_cap;
        Ok(fresh)
    }

    fn prepare(&self, plan: &PrepPlan, _sink: &dyn Progress) -> Result<Prepared> {
        self.prepared_readonly(plan)
    }

    fn prepared_readonly(&self, plan: &PrepPlan) -> Result<Prepared> {
        qwen4::check_approved_inputs(&self.library, plan)?;
        let info = validate_installed(&plan.build)?;
        let model = plan.model.first();
        if !model.is_file() {
            return Err(Error::Io {
                path: model.to_path_buf(),
                source: std::io::Error::from(std::io::ErrorKind::NotFound),
            });
        }
        let port = free_port().map_err(|e| Error::Io {
            path: PathBuf::from("127.0.0.1"),
            source: e,
        })?;
        #[derive(serde::Serialize)]
        struct Inputs<'a> {
            engine: &'static str,
            release: &'static str,
            upstream: &'static str,
            source_revision: &'static str,
            archive_sha256: &'static str,
            build: &'a BuildRef,
            package_root: String,
            server_exe: String,
            shards: Vec<(String, u64, u64)>,
            options: &'a LaunchOptions,
        }
        let package_root = component_path(&plan.build, "package_root")?;
        let exe_len = std::fs::metadata(&plan.build.server_exe)
            .map(|m| m.len())
            .unwrap_or(0);
        let mut shards = Vec::new();
        for s in &plan.model.shards {
            let m = std::fs::metadata(s).map_err(|source| Error::Io {
                path: s.clone(),
                source,
            })?;
            let mtime = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs());
            shards.push((s.to_string_lossy().into_owned(), m.len(), mtime));
        }
        let bytes = serde_json::to_vec(&Inputs {
            engine: "kvmem",
            release: info.release,
            upstream: info.upstream,
            source_revision: info.source_revision,
            archive_sha256: info.archive_sha256,
            build: &plan.build.build,
            package_root: package_root.to_string_lossy().into_owned(),
            server_exe: format!(
                "{}:{}:{}",
                plan.build.server_exe.display(),
                exe_len,
                info.variant.target()
            ),
            shards,
            options: &plan.options,
        })
        .expect("fingerprint inputs serialise");
        let fingerprint = hex::encode(Sha256::digest(bytes));
        Ok(Prepared {
            engine: EngineId::Kvmem,
            model: plan.model.clone(),
            options: plan.options.clone(),
            build: plan.build.clone(),
            port,
            fingerprint,
            artifacts: BTreeMap::new(),
        })
    }

    fn launch_spec(&self, prepared: &Prepared, preset: &Preset, hw: &HardwareFacts) -> LaunchSpec {
        let gpu_arg = match device_plan(&prepared.build, &prepared.options, hw) {
            Ok((arg, _)) => arg,
            Err(_) => String::new(),
        };
        self.spec_of(prepared, preset, &gpu_arg)
    }

    fn launch_spec_preview(
        &self,
        prepared: &Prepared,
        preset: &Preset,
        hw: &HardwareFacts,
    ) -> LaunchPreview {
        let (gpu_arg, plan) = match device_plan(&prepared.build, &prepared.options, hw) {
            Ok((arg, plan)) => (arg, plan),
            Err(e) => (
                String::new(),
                GpuPlan::engine_chooses(
                    prepared.options.tuning.devices.clone().unwrap_or(Devices::Auto),
                    Supported::Unknown,
                    e.to_string(),
                    GpuSet::default(),
                    Vec::new(),
                ),
            ),
        };
        let spec = self.spec_of(prepared, preset, &gpu_arg);
        LaunchPreview {
            spec,
            plan,
            probes: Vec::new(),
        }
    }

    fn launch_notes(&self, prepared: &Prepared, _hw: &HardwareFacts) -> Vec<String> {
        let mut notes = Vec::new();
        notes.push(format!(
            "KVMem runs as its own engine distribution in the library's engines/kvmem folder (this build: {} {}); its run folders are tagged kvmem and never share ordinary PolyStrata's active pointer, tokenizer folders or AppData state.",
            prepared.build.build.version,
            prepared.build.build.backend.label()
        ));
        notes.push("Inherited environment variables are cleared for this start. HOME, APPDATA, LOCALAPPDATA, TEMP/TMP and the model/tokenizer caches point at this run folder; files outside it are not used for state.".into());
        notes.push("KVMem's reviewed wrapper has no --offline flag. Plinth sets offline environment hints and KVMEM_NO_UPDATE_CHECK=1, but environment hints are not a network sandbox; real network isolation must be enforced by the host.".into());
        notes.push("The reviewed wrapper runs its worker with the package's own backends/polystrata folder as cwd; Plinth does not write into that folder and points the writable state roots (LOCALAPPDATA, HOME, APPDATA, TEMP/TMP, logs) at this run folder, but real package write behaviour has not been verified here.".into());
        notes
    }
}

/// The reviewed release's package version constant is kept re-exported for callers that show it.
pub const VERSION: &str = PACKAGE_VERSION;
