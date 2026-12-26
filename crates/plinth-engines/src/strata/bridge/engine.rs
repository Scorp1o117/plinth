use super::*;
use crate::gpuplan::GpuPlan;
use pec::{ContractError, ContractResult, DeviceSet, EngineManifest, Health, LaunchSpec, Prepared};

/// Generate Control's JSON once. On a retry the host owns both port fields.
#[allow(clippy::too_many_arguments)]
pub(super) fn template(
    adapter: &StrataAdapter,
    source: &Source,
    b: &InstalledBuild,
    py: &control::PyEnv,
    model: &ModelFiles,
    opts: &LaunchOptions,
    artifacts: &Files,
    preset: &Preset,
    gpu: &GpuPlan,
    hw: &HardwareFacts,
) -> Result<LaunchSpec> {
    let alias = opts.alias.clone().ok_or("missing Strata alias")?;
    let mut spec = match source {
        Source::Qwen4 { .. } => {
            let p = types::Prepared {
                engine: EngineId::Strata,
                model: model.clone(),
                options: opts.clone(),
                build: b.clone(),
                port: 0,
                fingerprint: String::new(),
                artifacts: artifacts.clone(),
            };
            let preview = adapter.launch_spec_preview(&p, preset, hw);
            if preview.plan.effective != gpu.effective
                || preview.plan.args != gpu.args
                || preview.plan.env != gpu.env
            {
                return Err("Strata device plan changed".into());
            }
            preview.spec
        }
        Source::Direct { entry, family, .. } => {
            let flag = match entry {
                Entry::Native => "--native",
                Entry::Model => "--model",
            };
            let mut args = vec![flag.into(), model.first().to_string_lossy().into_owned()];
            let tuning = control::EngineTuning::for_engine(EngineId::Strata, opts, hw);
            if control::extra_context(&opts.extra_args).is_none() {
                let context = control::engine_context_on(
                    preset.id,
                    opts,
                    model,
                    hw,
                    &tuning,
                    b.build.backend.gpu_vendor(),
                    Some(gpu),
                );
                args.extend(["--max-context".into(), context.to_string()]);
            }
            args.extend(gpu.args.clone());
            if let Some(kv) = tuning.kv {
                args.extend(["--kv".into(), kv.into()]);
            }
            if let Some(reserve) = tuning
                .vram_reserve_mib
                .filter(|_| !tuning.vram_reserve_from_extra)
            {
                args.extend(["--vram-reserve-mib".into(), reserve.to_string()]);
            }
            args.extend(opts.extra_args.clone());
            let split = matches!(
                gpu.supported,
                crate::gpuplan::Supported::ListAndSplit { .. }
            ) && gpu.effective.is_multi();
            let config = control::ControlConfig {
                exe: b.server_exe.clone(),
                backend: control::control_backend(b.build.backend),
                args,
                tokenizer: artifacts["tokenizer"].clone(),
                model_name: alias.clone(),
                family_model_name: family.clone(),
                components_dir: None,
                vision: None,
                gpu: if split {
                    hw.vendor_indices(&gpu.effective)
                } else {
                    vec![]
                },
                layer_split: split.then_some("auto"),
                arch: "",
                lib_dirs: vec![b.bin_dir.clone()],
                log_name: "strata.log",
                mtp_flag: false,
                drafting: opts.tuning.drafting.unwrap_or_default(),
                thinking_off: control::thinking_off_by_default(),
            };
            let mut line = control::control_spec(EngineId::Strata, py, &config, 0, alias);
            line.env.extend(gpu.env.iter().cloned());
            line
        }
    };
    let mut cfg: Value = serde_json::from_str(&spec.files[0].contents).map_err(detail)?;
    if let Source::Direct { arch, .. } = source {
        cfg["arch"] = json!(arch);
        cfg.as_object_mut().unwrap().remove("qwen4_mtp_mode");
    }
    if opts.mtp && opts.tuning.drafting == Some(types::Drafting::Off) {
        return Err("MTP conflicts with drafting off".into());
    }
    if let Some(mode) = opts
        .tuning
        .drafting
        .or_else(|| opts.mtp.then_some(types::Drafting::Mtp))
    {
        cfg["drafting"] = json!(mode.as_str());
        if cfg.get("qwen4_mtp_mode").is_some() {
            cfg["qwen4_mtp_mode"] = json!(mode.qwen4_mtp_mode());
        }
        if mode != types::Drafting::Off {
            cfg.as_object_mut().unwrap().remove("mtp");
        }
    }
    if let Some(draft) = &opts.draft_model {
        if matches!(
            opts.tuning.drafting,
            Some(types::Drafting::Off | types::Drafting::Mtp)
        ) || opts.mtp
            || opts.extra_args.iter().any(|a| {
                matches!(
                    a.split('=').next(),
                    Some("--draft" | "--no-draft" | "--mtp")
                )
            })
        {
            return Err("The explicit drafter conflicts with the requested drafting mode".into());
        }
        cfg["drafting"] = json!("dflash2");
        cfg["draft_model"] = json!(draft);
        // Recent Control distinguishes the user's own --spec/--draft-conf
        // from generated defaults when it configures speculative decoding.
        cfg["user_args"] = json!(&opts.extra_args);
        cfg.as_object_mut().unwrap().remove("mtp");
        cfg.as_object_mut().unwrap().remove("qwen4_mtp_mode");
        let args = cfg["args"]
            .as_array_mut()
            .ok_or("invalid Control arguments")?;
        let pos = args.len() - usize::from(args.last().is_some_and(|v| v == "--vision"));
        args.splice(
            pos..pos,
            [
                json!("--draft"),
                json!("dflash2"),
                json!("--draft-model"),
                json!(draft),
            ],
        );
    }
    spec.files[0].contents = serde_json::to_string_pretty(&cfg).map_err(detail)?;
    Ok(LaunchSpec {
        engine_id: EngineKey::from(EngineId::Strata),
        executable: spec.command,
        args: spec.args,
        env: spec.env,
        env_clear: spec.env_clear,
        cwd: spec.cwd,
        endpoint: spec.endpoint,
        files: spec.files,
    })
}

pub(super) struct Frozen {
    manifest: EngineManifest,
    prepared: Prepared,
    preset: Preset,
    hw: HardwareFacts,
    devices: DeviceSet,
    spec: LaunchSpec,
    watched: BTreeMap<PathBuf, FileStamp>,
    import: Option<registered::Import>,
    external: BTreeMap<PathBuf, String>,
    draft_import: Option<registered::Import>,
    draft_external: BTreeMap<PathBuf, String>,
    qwen: bool,
    proof: ContentProof,
}
impl Frozen {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        b: &InstalledBuild,
        p: &Prepared,
        preset: &Preset,
        hw: &HardwareFacts,
        gpu: GpuPlan,
        spec: LaunchSpec,
        watched: BTreeMap<PathBuf, FileStamp>,
        import: Option<registered::Import>,
        external: BTreeMap<PathBuf, String>,
        draft_import: Option<registered::Import>,
        draft_external: BTreeMap<PathBuf, String>,
        qwen: bool,
        proof: ContentProof,
    ) -> Result<Self> {
        let package = registered::package_root(b)?;
        let manifest = EngineManifest {
            schema: pec::SCHEMA,
            contract: pec::ContractVersion::V1,
            min_core_version: pec::core_version(),
            engine_id: EngineKey::from(EngineId::Strata),
            version: b.build.version.clone(),
            backend: b.build.backend,
            build_dir: package.clone(),
            executable: b
                .server_exe
                .strip_prefix(&package)
                .map_err(detail)?
                .to_path_buf(),
            health_path: "/health".into(),
            accepts_extra_args: true,
            toolchain: String::new(),
            arch: std::env::consts::ARCH.into(),
            trust: pec::ManifestTrust::BuiltIn,
        };
        pec::check_manifest_here(&manifest).map_err(|e| e.message)?;
        spec.validate(&b.root, 0)
            .map_err(|e| e.message)?;
        let devices = match gpu.unknown {
            Some(why) => DeviceSet::unknown(gpu.requested, why),
            None => DeviceSet::cards(gpu.requested, gpu.effective.indices),
        };
        Ok(Self {
            manifest,
            prepared: p.clone(),
            preset: preset.clone(),
            hw: hw.clone(),
            devices,
            spec,
            watched,
            import,
            external,
            draft_import,
            draft_external,
            qwen,
            proof,
        })
    }
    fn recheck(&self) -> Result<()> {
        for (path, stamp) in &self.watched {
            self.proof.recheck_stamp(path, stamp)?;
        }
        let p = &self.prepared;
        if let Some(import) = &self.import {
            import.recheck(&self.external)?;
        }
        if let Some(import) = &self.draft_import {
            import.recheck(&self.draft_external)?;
        }
        for role in ["strata/engine", "strata/gguf-exe", "strata/vision-reader"] {
            if let Some(path) = p.artifacts.get(role) {
                inside(&self.manifest.build_dir, path)?;
            }
        }
        if !self.qwen {
            let mut current = Vec::new();
            for item in std::fs::read_dir(&p.artifacts["tokenizer"]).map_err(detail)? {
                let path = item.map_err(detail)?.path();
                if path.is_file() {
                    current.push(path);
                }
            }
            current.sort();
            if current != p.model.companions {
                return Err("Strata tokenizer file set changed".into());
            }
        }
        if self.qwen && p.options.mmproj.is_none() {
            let first = p.model.first().ok_or("missing Strata model")?;
            let now = if p.model.format == ModelFormat::StrataPack {
                qwen4::native_vision(&qwen4::native_model(first).map_err(detail)?)
            } else {
                crate::vision::resolve(first, None).file
            };
            let old = p.artifacts.get("strata/auto-vision");
            if now.as_ref() != old {
                return Err("Automatic Strata vision pairing changed".into());
            }
        }
        Ok(())
    }
}

impl Engine for Frozen {
    fn manifest(&self) -> &EngineManifest {
        &self.manifest
    }
    fn capabilities(&self, _: &pec::EngineBuild, _: &HardwareFacts) -> pec::Capabilities {
        let mut c = pec::Capabilities::unknown();
        c.side_inputs = SideInputs {
            projector: self.qwen && self.prepared.model.format == ModelFormat::Gguf,
            draft: true,
            ple: self.qwen,
        };
        c
    }
    fn device_set(&self, _: &Prepared, _: &HardwareFacts) -> DeviceSet {
        self.devices.clone()
    }
    fn device_set_readonly(&self, p: &Prepared, hw: &HardwareFacts) -> DeviceSet {
        self.device_set(p, hw)
    }
    fn launch(
        &self,
        p: &Prepared,
        preset: &Preset,
        hw: &HardwareFacts,
        port: u16,
    ) -> ContractResult<LaunchSpec> {
        let invalid = |s| ContractError::blocked(pec::BlockCode::InvalidLaunchSpec, s);
        if port == 0 || p != &self.prepared || preset != &self.preset || hw != &self.hw {
            return Err(invalid(
                "Strata launch differs from its approved plan".to_string(),
            ));
        }
        self.recheck().map_err(invalid)?;
        let mut spec = self.spec.clone();
        let mut cfg: Value =
            serde_json::from_str(&spec.files[0].contents).map_err(|e| invalid(e.to_string()))?;
        cfg["port"] = json!(port);
        spec.files[0].contents =
            serde_json::to_string_pretty(&cfg).map_err(|e| invalid(e.to_string()))?;
        let arg = spec
            .args
            .iter()
            .position(|a| a == "--port")
            .and_then(|i| spec.args.get_mut(i + 1))
            .ok_or_else(|| invalid("Missing Control port".into()))?;
        *arg = port.to_string();
        spec.endpoint.port = port;
        spec.validate(&p.build.build_dir, port)
            .map_err(ContractError::Blocked)?;
        Ok(spec)
    }
    fn health<'a>(&'a self, spec: &'a LaunchSpec) -> pec::Fut<'a, Health> {
        Box::pin(async move {
            const PATH: &str = "/health";
            let refused =
                |msg| Health::refused(PATH, pec::EngineError::new(msg).log(spec.cwd.clone()));
            let client = match reqwest::Client::builder()
                .timeout(Duration::from_secs(2))
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .build()
            {
                Ok(c) => c,
                Err(e) => return refused(e.to_string()),
            };
            let Ok(mut response) = client
                .get(format!("http://127.0.0.1:{}{PATH}", spec.endpoint.port))
                .send()
                .await
            else {
                return Health::loading(PATH);
            };
            let status = response.status();
            if status.is_success() {
                return Health::ready(PATH);
            }
            if status == reqwest::StatusCode::SERVICE_UNAVAILABLE {
                return Health::loading(PATH);
            }
            let mut body = Vec::new();
            while let Ok(Some(chunk)) = response.chunk().await {
                body.extend_from_slice(&chunk[..chunk.len().min(4096 - body.len())]);
                if body.len() == 4096 {
                    break;
                }
            }
            refused(format!(
                "Strata Control HTTP {status}: {}",
                String::from_utf8_lossy(&body)
            ))
        })
    }
    fn stop(&self, _: &LaunchSpec) -> Option<pec::StopPlan> {
        None
    }
}
