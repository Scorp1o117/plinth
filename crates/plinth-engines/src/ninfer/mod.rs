//! NInfer adapter: `ninfer-serve-120a.exe` serves a single native `.ninfer` pack (a
//! ternary/PTQ1 quantised Qwen3.8-27B) over an OpenAI-compatible HTTP API.
//!
//! NInfer is added locally for the model the toolbox already ships on this PC. Unlike llama.cpp
//! it has no download catalogue here: a build is *imported* from the folder a person already has
//! (`ninfer-serve*.exe` next to its DLLs), never fetched. The model is a `.ninfer` file, read in
//! place; it is not a GGUF and no header is parsed for it.

pub mod bridge;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::adapter::{EngineAdapter, Progress, SideInputs};
use crate::engine_build::{self, BuildMeta, LinkItem};
use crate::error::{Error, Result};
use crate::hardware::HardwareFacts;
use crate::library::Library;
use crate::supervisor::free_port;
use crate::types::*;

/// The published NInfer engine tag this PC's pack was built for (the folder is
/// `infer-engine-sm120a-20261002`). Imports of another folder keep their own tag.
const RELEASE: &str = "sm120a-20261002";

pub struct NInferAdapter {
    library: Library,
    scan_dirs: Vec<(PathBuf, String)>,
}

impl NInferAdapter {
    pub fn new(library: Library) -> Self {
        Self { library, scan_dirs: Vec::new() }
    }

    pub fn with_scan_dir(mut self, dir: impl Into<PathBuf>, origin: impl Into<String>) -> Self {
        self.scan_dirs.push((dir.into(), origin.into()));
        self
    }

    pub fn library(&self) -> &Library {
        &self.library
    }

    /// The `.ninfer` file a prepared launch reads.
    fn model_file(prepared: &crate::types::Prepared) -> Result<PathBuf> {
        prepared.model.shards.first().cloned().ok_or_else(|| Error::Unsupported("the model names no file".into()))
    }

    /// Find one `ninfer-serve*.exe` in `dir` (searched a few levels deep), returning the folder that
    /// holds it. The engine folder is the one with the executable and its DLLs beside it.
    fn find_engine(dir: &Path) -> Option<PathBuf> {
        fn walk(dir: &Path, depth: u32) -> Option<PathBuf> {
            if depth > 4 {
                return None;
            }
            let rd = std::fs::read_dir(dir).ok()?;
            for e in rd.flatten() {
                let p = e.path();
                if p.is_file() {
                    let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
                    if name.starts_with("ninfer-serve") && name.ends_with(".exe") {
                        return p.parent().map(Path::to_path_buf);
                    }
                } else if p.is_dir() {
                    if let Some(found) = walk(&p, depth + 1) {
                        return Some(found);
                    }
                }
            }
            None
        }
        walk(dir, 0)
    }

    fn server_exe(root: &Path) -> Option<PathBuf> {
        let rd = std::fs::read_dir(root).ok()?;
        let mut best: Option<PathBuf> = None;
        for e in rd.flatten() {
            let p = e.path();
            if !p.is_file() {
                continue;
            }
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
            if name.starts_with("ninfer-serve") && name.ends_with(".exe") {
                return Some(p);
            }
            if name.ends_with(".exe") && best.is_none() {
                best = Some(p);
            }
        }
        best
    }

    fn dir_size(dir: &Path) -> u64 {
        let mut total = 0u64;
        if let Ok(rd) = std::fs::read_dir(dir) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_file() {
                    total += std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
                } else if p.is_dir() {
                    total += Self::dir_size(&p);
                }
            }
        }
        total
    }

    /// Turn a found engine folder into a [`FoundBuild`].
    fn found_build(&self, root: PathBuf, origin: String) -> Option<FoundBuild> {
        let server_exe = Self::server_exe(&root)?;
        let folder = root.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let version = folder.strip_prefix("infer-engine-").unwrap_or(RELEASE).to_string();
        let version = if version.is_empty() { RELEASE.to_string() } else { version };
        Some(FoundBuild {
            engine: EngineId::Ninfer,
            version,
            backend: Backend::Cuda13,
            root: root.clone(),
            server_exe,
            commit: None,
            origin,
            size_bytes: Self::dir_size(&root),
            components: BTreeMap::new(),
            recognition: Some("folder with a ninfer-serve executable".into()),
            missing: Vec::new(),
        })
    }

    fn discovery(&self) -> Vec<FoundBuild> {
        let mut out: Vec<FoundBuild> = Vec::new();
        let mut seen: Vec<PathBuf> = Vec::new();
        for (dir, origin) in &self.scan_dirs {
            if let Some(root) = Self::find_engine(dir) {
                let key = root.canonicalize().unwrap_or(root.clone());
                if seen.contains(&key) {
                    continue;
                }
                seen.push(key);
                if let Some(f) = self.found_build(root, origin.clone()) {
                    out.push(f);
                }
            }
        }
        out
    }
}

impl EngineAdapter for NInferAdapter {
    fn id(&self) -> EngineId {
        EngineId::Ninfer
    }

    fn probe_support(&self, _hw: &HardwareFacts) -> Support {
        Support {
            level: SupportLevel::Works,
            reasons: vec![format!(
                "NInfer serves a native .ninfer pack over an OpenAI-compatible API (CUDA, pinned {RELEASE}). It is imported from a folder you already have; Plinth does not download it."
            )],
            warnings: Vec::new(),
        }
    }

    fn discover_existing(&self) -> Vec<FoundBuild> {
        self.discovery()
    }

    fn discover_existing_readonly(&self) -> Vec<FoundBuild> {
        self.discovery()
    }

    fn recommend_build(&self, _hw: &HardwareFacts) -> Option<BuildRef> {
        None
    }

    fn install(&self, _version: &BuildRef, _sink: &dyn Progress) -> Result<InstalledBuild> {
        Err(Error::Unsupported(
            "NInfer is imported from an existing folder (`plinth engine import --engine ninfer --scan <folder>`); it is not downloaded by Plinth.".into(),
        ))
    }

    fn import(&self, found: &FoundBuild, sink: &dyn Progress) -> Result<InstalledBuild> {
        let server_exe_rel = found
            .server_exe
            .strip_prefix(&found.root)
            .map(Path::to_path_buf)
            .unwrap_or_else(|_| found.server_exe.clone());
        let meta = BuildMeta {
            build: BuildRef { engine: EngineId::Ninfer, version: found.version.clone(), backend: found.backend },
            commit: found.commit.clone(),
            server_exe_rel,
            linked_components: Vec::new(),
            external_components: Vec::new(),
            library_components: Vec::new(),
            imported_from: found.root.clone(),
        };
        let items = vec![LinkItem { from: found.root.clone(), to: PathBuf::from(".") }];
        engine_build::import_build(&self.library, &meta, &items, sink)
    }

    fn installed(&self) -> Vec<InstalledBuild> {
        engine_build::installed_builds(&self.library, EngineId::Ninfer)
    }

    fn presets(&self) -> Vec<Preset> {
        vec![
            Preset { id: PresetId::Balanced, label: "Balanced".into(), summary: "A moderate 128K conversation window with a 64K KV cache.".into() },
            Preset { id: PresetId::LongContext, label: "Long context".into(), summary: "The pack's full 256K context window; uses more memory.".into() },
            Preset { id: PresetId::LowVram, label: "Low video memory".into(), summary: "A smaller window (80K) and KV cache to keep video memory low.".into() },
        ]
    }

    fn side_inputs(&self) -> SideInputs {
        SideInputs::NONE
    }

    fn plan(&self, model: &ModelFiles, opts: &LaunchOptions) -> Result<PrepPlan> {
        if !opts.extra_args.is_empty() {
            return Err(Error::Unsupported(
                "NInfer is started from a fixed command line and takes no extra arguments in Plinth.".into(),
            ));
        }
        let installed = self.installed();
        let build = match &opts.build {
            Some(want) => installed.into_iter().find(|b| &b.build == want),
            None => installed.into_iter().next(),
        }
        .ok_or_else(|| Error::NoBuild { engine: "NInfer".into() })?;
        let first = model.shards.first().cloned().ok_or_else(|| Error::Unsupported("the model names no file".into()))?;
        if !first.is_file() {
            return Err(Error::Io { path: first, source: std::io::Error::from(std::io::ErrorKind::NotFound) });
        }
        Ok(PrepPlan {
            engine: EngineId::Ninfer,
            model: model.clone(),
            options: opts.clone(),
            build,
            steps: vec![format!("Start NInfer {} and serve {} in place.", RELEASE, model.name)],
            extra_disk_bytes: 0,
            warnings: Vec::new(),
            derived: None,
            write_cap: None,
            input_identity: None,
            native_pack: None,
        })
    }

    fn prepared_readonly(&self, plan: &PrepPlan) -> Result<Prepared> {
        for s in &plan.model.shards {
            if !s.is_file() {
                return Err(Error::Io { path: s.clone(), source: std::io::Error::from(std::io::ErrorKind::NotFound) });
            }
        }
        let port = free_port().map_err(|e| Error::Io { path: PathBuf::from("127.0.0.1"), source: e })?;
        let artifacts: BTreeMap<String, PathBuf> = BTreeMap::new();
        let fingerprint = crate::llama_cpp::fingerprint(plan, &artifacts)?;
        Ok(Prepared {
            engine: EngineId::Ninfer,
            model: plan.model.clone(),
            options: plan.options.clone(),
            build: plan.build.clone(),
            port,
            fingerprint,
            artifacts,
        })
    }

    fn prepare(&self, plan: &PrepPlan, _sink: &dyn Progress) -> Result<Prepared> {
        self.prepared_readonly(plan)
    }

    fn launch_spec(&self, prepared: &Prepared, preset: &Preset, _hw: &HardwareFacts) -> LaunchSpec {
        let model = Self::model_file(prepared).unwrap_or_default();
        let exe = prepared.build.server_exe.clone();
        let (preset_context, kv) = match preset.id {
            PresetId::LongContext => (262_144u32, 131_072u32),
            PresetId::LowVram => (81_920u32, 16_384u32),
            PresetId::Balanced => (131_072u32, 65_536u32),
        };
        // The instance's own `launch.context` wins over the preset's default, so a record can name the exact
        // window the engine was tuned for (the toolbox's 27B uses 262144 with a 65536 KV cache).
        let context = prepared.options.context.unwrap_or(preset_context);
        let mut args: Vec<String> = vec![
            model.to_string_lossy().into_owned(),
            "--host".into(), "127.0.0.1".into(),
            "--port".into(), prepared.port.to_string(),
            "--model-id".into(), prepared.options.alias.clone().unwrap_or_else(|| prepared.model.name.clone()),
            "--max-context".into(), context.to_string(),
            "--kv-capacity".into(), kv.to_string(),
            "--kv-dtype".into(), "k8v4".into(),
            "--host-kv-mib".into(), "32768".into(),
            "--prefill-chunk".into(), "1024".into(),
            "--spec".into(), "mtp".into(),
            "--draft-tokens".into(), "4".into(),
            "--default-max-tokens".into(), "32768".into(),
            "--default-reasoning-effort".into(), "none".into(),
            "--max-concurrency".into(), "1".into(),
            "--max-shared-prefixes".into(), "0".into(),
            "--presence-penalty".into(), "0".into(),
            "--temperature".into(), "0.7".into(),
            "--top-p".into(), "0.9".into(),
            "--top-k".into(), "20".into(),
            "--no-cuda-graph".into(),
        ];
        // The five KV-window switches the pack documents, then the ternary fast path.
        let _ = &mut args;
        let mut env: BTreeMap<String, String> = BTreeMap::new();
        for (k, v) in [
            ("NINFER_KV_WINDOW", "16384"),
            ("NINFER_KV_RETRIEVE", "8192"),
            ("NINFER_KV_RING", "1"),
            ("NINFER_HOST_PAGEABLE", "1"),
            ("NINFER_KV_REUSE_HOSTBACKED", "1"),
            ("NINFER_TERNARY_PTQ1_FAST", "1"),
        ] {
            env.insert(k.to_string(), v.to_string());
        }
        let cwd = exe.parent().map(Path::to_path_buf).unwrap_or_else(|| prepared.build.root.clone());
        LaunchSpec {
            engine: EngineId::Ninfer,
            command: exe,
            args,
            env,
            cwd,
            endpoint: Endpoint { port: prepared.port, health_path: "/v1/models".into(), alias: prepared.options.alias.clone().unwrap_or_else(|| prepared.model.name.clone()) },
            files: Vec::new(),
        }
    }
}
